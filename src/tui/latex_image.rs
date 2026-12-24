//! Sandboxed local `latex` + `dvipng` rasterizer for inline conversation block math.
//!
//! Security model (untrusted model output):
//! - Rejects control characters, `^^` escapes, and dangerous TeX primitives on word boundaries.
//! - Runs inside an isolated `tempfile::TempDir` with `-no-shell-escape -no-parse-first-line`.
//! - Strips TeX search-path env vars and forces `openin_any=p`, `openout_any=p`, `shell_escape=f`.
//! - Passes `--nogs` to `dvipng` so Ghostscript is never spawned.
//! - Enforces a single total wall-clock timeout across both processes and kills the process group
//!   on Unix when `feature = "local"` is enabled.
//! - Bounds source length, log capture, and decoded PNG dimensions/area/bytes.

use image::DynamicImage;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, OpenOptions},
    io::{Read, Seek, SeekFrom},
    path::Path,
    process::{Command, Stdio},
    sync::OnceLock,
    time::{Duration, Instant},
};

const MAX_SOURCE_BYTES: usize = 16 * 1024;
const MAX_PNG_BYTES: usize = 8 * 1024 * 1024;
const MAX_PNG_DIMENSION: u32 = 4096;
const MAX_PNG_MEGAPIXELS: u64 = 16_000_000;
const MAX_LOG_TAIL_BYTES: u64 = 4096;
const TOTAL_TIMEOUT: Duration = Duration::from_secs(8);
const FALLBACK_DPI: u32 = 240;
const DPI_QUANTUM: u32 = 12;

const BLOCKED_COMMANDS: &[&str] = &[
    "input",
    "include",
    "openin",
    "openout",
    "read",
    "write",
    "immediate",
    "usepackage",
    "RequirePackage",
    "documentclass",
    "LoadClass",
    "special",
    "pdfliteral",
    "pdfobj",
    "pdffile",
    "directlua",
    "catcode",
    "csname",
    "expandafter",
    "def",
    "edef",
    "gdef",
    "xdef",
    "let",
    "futurelet",
    "newwrite",
    "newread",
    "loop",
    "repeat",
    "verbatiminput",
    "lstinputlisting",
    "includegraphics",
];

const STRIPPED_TEX_ENV: &[&str] = &[
    "TEXINPUTS",
    "TEXMFCNF",
    "TEXMFHOME",
    "TEXMFLOCAL",
    "TEXMFVAR",
    "TEXMFCONFIG",
    "MFINPUTS",
    "MPINPUTS",
    "BSTINPUTS",
    "BIBINPUTS",
];

pub(super) fn quantized_dpi(cell_height: u16) -> u32 {
    if cell_height == 0 {
        return FALLBACK_DPI;
    }
    let raw = (u32::from(cell_height) * 9).clamp(240, 480);
    (raw + DPI_QUANTUM / 2) / DPI_QUANTUM * DPI_QUANTUM
}

pub(super) fn render_key(source: &str, dark: bool, fg: (u8, u8, u8), dpi: u32) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"latex-v1\0");
    hasher.update(if dark { b"dark\0" } else { b"light" });
    hasher.update([fg.0, fg.1, fg.2]);
    hasher.update(dpi.to_le_bytes());
    hasher.update(b"\0");
    hasher.update(source.as_bytes());
    crate::hex_encode(&hasher.finalize())
}

pub(super) fn toolchain_available() -> bool {
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AVAILABLE.get_or_init(|| on_path("latex") && on_path("dvipng"))
}

fn on_path(name: &str) -> bool {
    let Some(paths) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&paths).any(|dir| dir.join(name).is_file())
}

fn has_cjk(text: &str) -> bool {
    text.chars().any(|c| {
        matches!(
            c as u32,
            0x2E80..=0x9FFF | 0xF900..=0xFAFF | 0xFF00..=0xFFEF | 0x20000..=0x2FFFF
        )
    })
}

pub(super) fn validate_source(source: &str) -> Result<(), String> {
    let trimmed = source.trim();
    if trimmed.is_empty() {
        return Err("公式为空".into());
    }
    if source.len() > MAX_SOURCE_BYTES {
        return Err(format!("公式超出 {} KiB 上限", MAX_SOURCE_BYTES / 1024));
    }
    if source
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    {
        return Err("公式包含不支持的控制字符".into());
    }
    if source.contains("^^") {
        return Err("公式包含被禁止的 TeX 转义序列".into());
    }
    if source.contains("\\end{document}") || source.contains("\\begin{document}") {
        return Err("公式不能包含 document 环境".into());
    }
    // Check `\command` tokens on word boundaries (including `\@` variants like `\@@input`).
    let bytes = source.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            let mut start = i + 1;
            while start < bytes.len() && bytes[start] == b'@' {
                start += 1;
            }
            let mut end = start;
            while end < bytes.len() && bytes[end].is_ascii_alphabetic() {
                end += 1;
            }
            if end > start {
                let cmd = &source[start..end];
                if BLOCKED_COMMANDS.iter().any(|b| b.eq_ignore_ascii_case(cmd)) {
                    return Err(format!("公式包含被禁止的指令 \\{cmd}"));
                }
                i = end;
                continue;
            }
        }
        i += 1;
    }
    Ok(())
}

fn wrap_document(source: &str) -> String {
    let body = source.trim();
    if has_cjk(body) {
        format!(
            "\\documentclass{{article}}\n\
             \\pagestyle{{empty}}\n\
             \\usepackage{{amsmath,amssymb}}\n\
             \\usepackage{{CJKutf8}}\n\
             \\begin{{document}}\n\
             \\begin{{CJK*}}{{UTF8}}{{gbsn}}\n\
             \\[\n\\displaystyle\n{body}\n\\]\n\
             \\end{{CJK*}}\n\
             \\end{{document}}\n"
        )
    } else {
        format!(
            "\\documentclass{{article}}\n\
             \\pagestyle{{empty}}\n\
             \\usepackage{{amsmath,amssymb}}\n\
             \\begin{{document}}\n\
             \\[\n\\displaystyle\n{body}\n\\]\n\
             \\end{{document}}\n"
        )
    }
}

fn dvipng_rgb(fg: (u8, u8, u8)) -> String {
    format!(
        "rgb {:.6} {:.6} {:.6}",
        f32::from(fg.0) / 255.0,
        f32::from(fg.1) / 255.0,
        f32::from(fg.2) / 255.0
    )
}

fn read_log_tail(path: &Path) -> String {
    let Ok(mut file) = fs::File::open(path) else {
        return String::new();
    };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    if len > MAX_LOG_TAIL_BYTES {
        let _ = file.seek(SeekFrom::Start(len - MAX_LOG_TAIL_BYTES));
    }
    let mut buf = Vec::new();
    let _ = file.read_to_end(&mut buf);
    String::from_utf8_lossy(&buf)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn run_sandboxed(
    mut cmd: Command,
    workdir: &Path,
    log_path: &Path,
    deadline: Instant,
) -> Result<(), String> {
    let log = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(log_path)
        .map_err(|e| format!("无法创建 TeX 日志：{e}"))?;
    let log_err = log
        .try_clone()
        .map_err(|e| format!("无法复制 TeX 日志句柄：{e}"))?;

    for var in STRIPPED_TEX_ENV {
        cmd.env_remove(var);
    }
    cmd.current_dir(workdir)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(log_err))
        .env("openin_any", "p")
        .env("openout_any", "p")
        .env("shell_escape", "f")
        .env("TEXMFOUTPUT", workdir);

    #[cfg(all(unix, feature = "local"))]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }

    let mut child = cmd.spawn().map_err(|e| format!("启动 TeX 命令失败：{e}"))?;
    let pid = child.id();
    let mut poll_ms = 2u64;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => {
                let tail = read_log_tail(log_path);
                return Err(if tail.is_empty() {
                    format!("TeX 渲染失败（退出码 {status}）")
                } else {
                    format!("TeX 渲染失败：{tail}")
                });
            }
            Ok(None) if Instant::now() >= deadline => {
                #[cfg(all(unix, feature = "local"))]
                unsafe {
                    libc::kill(-(pid as i32), libc::SIGKILL);
                }
                #[cfg(not(all(unix, feature = "local")))]
                let _ = pid;
                let _ = child.kill();
                let _ = child.wait();
                return Err("TeX 渲染超时".into());
            }
            Ok(None) => {
                std::thread::sleep(Duration::from_millis(poll_ms));
                poll_ms = match poll_ms {
                    2 => 5,
                    _ => 15,
                };
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("等待 TeX 进程失败：{e}"));
            }
        }
    }
}

/// Render a display-mode LaTeX formula to transparent PNG bytes and decoded `DynamicImage`.
pub(super) fn render_png(
    source: &str,
    fg: (u8, u8, u8),
    dpi: u32,
) -> Result<(Vec<u8>, DynamicImage), String> {
    validate_source(source)?;
    if !toolchain_available() {
        return Err("未检测到 latex 或 dvipng".into());
    }
    let dir = tempfile::Builder::new()
        .prefix("praxis-latex-")
        .tempdir()
        .map_err(|e| format!("创建临时目录失败：{e}"))?;
    let work = dir.path();
    let tex_path = work.join("formula.tex");
    let dvi_path = work.join("formula.dvi");
    let png_path = work.join("formula.png");
    let log_path = work.join("cmd.log");
    fs::write(&tex_path, wrap_document(source)).map_err(|e| format!("写入公式失败：{e}"))?;

    let deadline = Instant::now() + TOTAL_TIMEOUT;
    let mut latex = Command::new("latex");
    latex.args([
        "-interaction=nonstopmode",
        "-halt-on-error",
        "-no-shell-escape",
        "-no-parse-first-line",
        "formula.tex",
    ]);
    run_sandboxed(latex, work, &log_path, deadline)?;
    if !dvi_path.is_file() {
        return Err("latex 未生成 DVI 输出".into());
    }

    let mut dvipng = Command::new("dvipng");
    dvipng
        .args([
            "-D",
            &dpi.clamp(120, 480).to_string(),
            "-T",
            "tight",
            "-bg",
            "Transparent",
            "-fg",
        ])
        .arg(dvipng_rgb(fg))
        .args(["--nogs", "-q", "-o", "formula.png", "formula.dvi"]);
    run_sandboxed(dvipng, work, &log_path, deadline)?;

    let meta = fs::metadata(&png_path).map_err(|e| format!("读取 PNG 元数据失败：{e}"))?;
    if meta.len() == 0 || meta.len() > MAX_PNG_BYTES as u64 {
        return Err("生成的公式 PNG 体积超出限制".into());
    }
    let bytes = fs::read(&png_path).map_err(|e| format!("读取公式 PNG 失败：{e}"))?;
    let img = image::load_from_memory(&bytes).map_err(|e| format!("解码公式 PNG 失败：{e}"))?;
    let (w, h) = (img.width(), img.height());
    if w == 0
        || h == 0
        || w > MAX_PNG_DIMENSION
        || h > MAX_PNG_DIMENSION
        || u64::from(w) * u64::from(h) > MAX_PNG_MEGAPIXELS
    {
        return Err(format!("生成的公式 PNG 尺寸超出限制 ({w}x{h})"));
    }
    Ok((bytes, img))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validator_blocks_dangerous_primitives_and_allows_math() {
        assert!(validate_source("e^{i\\pi}+1=0").is_ok());
        assert!(validate_source(r"\lim_{n\to\infty}\left(1+\frac1n\right)^n").is_ok());
        assert!(validate_source(r"\begin{pmatrix}1&2\\3&4\end{pmatrix}").is_ok());
        assert!(validate_source(r"\text{损失} = \frac{1}{n}\sum_{i=1}^n x_i").is_ok());

        for bad in [
            "",
            "   ",
            r"\input{/etc/passwd}",
            r"\@@input{/etc/passwd}",
            r"\write18{id}",
            r"\immediate\write18{id}",
            r"\openin0=/etc/passwd",
            r"\csname input\endcsname",
            r"\catcode`\@=11",
            r"^^5cinput",
            r"\end{document}\input{x}",
            r"\special{ps: ...}",
            "a\x07b",
        ] {
            assert!(validate_source(bad).is_err(), "must block: {bad}");
        }
        assert!(validate_source(&"x".repeat(MAX_SOURCE_BYTES + 1)).is_err());
    }

    #[test]
    fn renders_screenshot_formulas_with_local_latex_dvipng() {
        if !toolchain_available() {
            return;
        }
        let samples = [
            "e^{i\\pi}+1=0",
            r"\lim_{n\to\infty}\left(1+\frac1n\right)^n = e",
            r"\int_{-\infty}^{\infty} e^{-x^2}\,dx = \sqrt{\pi}",
            r"\sum_{k=1}^{n} \frac{1}{k^2} \to \frac{\pi^2}{6}",
            r"\begin{pmatrix} a & b \\ c & d \end{pmatrix}",
            r"\begin{aligned} f(x) &= x^2 + 1 \\ f'(x) &= 2x \end{aligned}",
            r"\text{均方误差} = \frac{1}{n}\sum_{i=1}^n (y_i - \hat{y}_i)^2",
        ];
        for formula in samples {
            let (light_png, light_img) = render_png(formula, (0x20, 0x28, 0x32), 240).unwrap();
            let (dark_png, dark_img) = render_png(formula, (0xE3, 0xE8, 0xEF), 240).unwrap();
            assert!(!light_png.is_empty() && light_img.width() > 0 && light_img.height() > 0);
            assert_eq!(
                (light_img.width(), light_img.height()),
                (dark_img.width(), dark_img.height())
            );
            let light_rgba = light_img.to_rgba8();
            assert!(
                light_rgba.pixels().any(|p| p[3] == 0),
                "expected transparent bg"
            );
            assert!(
                light_rgba
                    .pixels()
                    .any(|p| p[3] > 200 && p[0] < 80 && p[1] < 80 && p[2] < 80),
                "expected dark glyph pixels for light theme"
            );
            let dark_rgba = dark_img.to_rgba8();
            assert!(
                dark_rgba
                    .pixels()
                    .any(|p| p[3] > 200 && p[0] > 180 && p[1] > 180 && p[2] > 180),
                "expected light glyph pixels for dark theme"
            );
            assert_ne!(light_png, dark_png);
        }
    }
}
