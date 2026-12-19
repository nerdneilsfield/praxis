use mermaid_text::detect::DiagramKind;
use mermaid_to_svg::MermaidTheme;

pub(super) fn detect_mermaid(source: &str) -> Option<DiagramKind> {
    mermaid_text::detect::detect(source).ok()
}

/// Theme shared by the high-resolution Mermaid renderer and TUI metadata.
/// The text renderer keeps terminal colors, while this is the canonical palette
/// used when a diagram is promoted to SVG/PNG.
pub(super) fn mermaid_theme(dark: bool) -> MermaidTheme {
    if dark {
        let mut theme = MermaidTheme::dark();
        theme.background = "#202630".into();
        theme.node_fill = "#283241".into();
        theme.node_stroke = "#70D8DC".into();
        theme.text_color = "#E3E8EF".into();
        theme.edge_color = "#A9B5C7".into();
        theme.subgraph_fill = "#192029".into();
        theme.subgraph_stroke = "#475569".into();
        theme
    } else {
        let mut theme = MermaidTheme::light();
        theme.background = "#EEF2F6".into();
        theme.node_fill = "#FFFFFF".into();
        theme.node_stroke = "#006873".into();
        theme.text_color = "#202832".into();
        theme.edge_color = "#4B5563".into();
        theme.subgraph_fill = "#E2F1F2".into();
        theme.subgraph_stroke = "#7A8B99".into();
        theme
    }
}
