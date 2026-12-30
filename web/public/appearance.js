(function () {
  try {
    var darkPalettes = { sumi: 1, kachi: 1, kintsugi: 1, ruri: 1, fuji: 1, matsu: 1 };
    var lightPalettes = { kinari: 1, seiji: 1, rikyu: 1, yuki: 1, sakura: 1, kohaku: 1 };
    var savedPalette = localStorage.getItem("praxis-palette");
    var savedTheme = localStorage.getItem("praxis-theme");
    var palette = savedPalette;
    var theme = savedTheme;
    if (palette && darkPalettes[palette]) {
      theme = "dark";
    } else if (palette && lightPalettes[palette]) {
      theme = "light";
    } else {
      theme =
        savedTheme === "light" || savedTheme === "dark"
          ? savedTheme
          : window.matchMedia("(prefers-color-scheme: light)").matches
            ? "light"
            : "dark";
      palette = theme === "light" ? "kinari" : "sumi";
    }
    var paletteThemeColors = {
      kinari: "#fbfaf5",
      seiji: "#f3f6f4",
      rikyu: "#f5f1e8",
      sumi: "#131519",
      kachi: "#0d121c",
      kintsugi: "#11100f",
      yuki: "#fbfdff",
      sakura: "#fff8fa",
      kohaku: "#fffbef",
      ruri: "#050e22",
      fuji: "#130b1c",
      matsu: "#021712",
    };
    document.documentElement.dataset.theme = theme;
    document.documentElement.dataset.palette = palette;
    var metaTheme = document.querySelector('meta[name="theme-color"]');
    if (metaTheme && paletteThemeColors[palette]) {
      metaTheme.setAttribute("content", paletteThemeColors[palette]);
    }
    var density = localStorage.getItem("praxis-density");
    if (density === "compact" || density === "comfortable" || density === "spacious") {
      document.documentElement.dataset.density = density;
    }
    var fs = localStorage.getItem("praxis-font-scale");
    if (["xs", "sm", "md", "lg", "xl"].includes(fs)) {
      document.documentElement.dataset.fontScale = fs;
    }
  } catch (_) {
    document.documentElement.dataset.theme = "dark";
    document.documentElement.dataset.palette = "sumi";
    var fallbackMeta = document.querySelector('meta[name="theme-color"]');
    if (fallbackMeta) {
      fallbackMeta.setAttribute("content", "#131519");
    }
  }
})();
