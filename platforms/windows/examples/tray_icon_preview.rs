//! Writes an HTML page that shows every tray icon state, with and without the check that marks
//! masked sensitive information (black on light taskbars, white on dark ones), at
//! the icon sizes of 100%, 125%, 150%, and 200% display scaling, on light and dark taskbars, at
//! real size and enlarged. Runs on any platform:
//!
//! ```text
//! cargo run -p tsuzuki-windows --example tray_icon_preview -- tray-icons.html
//! ```

use std::fmt::Write as _;
use tsuzuki_windows::overlay_logic::{add_mask_badge, badge_color, tray_icon_pixels_colored};
use tsuzuki_windows::tray_status::TrayStatus;

/// The small icon size (`SM_CXSMICON`) at each display scale.
const SCALES: [(u32, usize); 4] = [(100, 16), (125, 20), (150, 24), (200, 32)];

const STATES: [(&str, TrayStatus); 4] = [
    ("Active", TrayStatus::Active),
    ("Waiting (gray)", TrayStatus::WaitingForKey),
    ("Paused", TrayStatus::Paused),
    ("Error", TrayStatus::Error),
];

fn main() {
    let path = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "tray-icons.html".to_owned());
    let mut icons = String::from("[");
    for theme in ["light", "dark"] {
        for (state, status) in STATES {
            for badge in [false, true] {
                for (scale, size) in SCALES {
                    let mut pixels = tray_icon_pixels_colored(size, 0.0, status.dot_colors());
                    if badge {
                        add_mask_badge(&mut pixels, size, badge_color(theme == "light"));
                    }
                    let _ = write!(
                    icons,
                    "{{\"theme\":\"{theme}\",\"state\":\"{state}\",\"badge\":{badge},\"scale\":{scale},\"size\":{size},\"pixels\":{pixels:?}}},"
                );
                }
            }
        }
    }
    icons.pop();
    icons.push(']');
    let page = TEMPLATE.replace("/*ICONS*/", &icons);
    if let Err(error) = std::fs::write(&path, page) {
        eprintln!("{path}: {error}");
        std::process::exit(1);
    }
    println!("Wrote {path}");
}

const TEMPLATE: &str = r#"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<title>Tsuzuki tray icons</title>
<style>
  body { font: 14px system-ui, sans-serif; margin: 24px; color: #1f2328; background: #fff; }
  h1 { font-size: 20px; margin: 0 0 4px; }
  p.note { margin: 0 0 20px; color: #59636e; }
  table { border-collapse: collapse; margin-bottom: 28px; }
  th, td { padding: 8px 12px; text-align: center; vertical-align: middle; }
  th { font-weight: 600; font-size: 12px; color: #59636e; }
  td.label { text-align: left; white-space: nowrap; }
  .light { background: #f3f3f3; }
  .dark { background: #202020; color: #fff; }
  canvas { image-rendering: pixelated; display: block; margin: 0 auto; }
  .pair { display: flex; gap: 10px; align-items: center; justify-content: center; }
</style>
</head>
<body>
<h1>Tsuzuki tray icons</h1>
<p class="note">Each cell shows the icon at real size (one icon pixel per screen pixel) and enlarged 6&times;. Sizes follow the small icon size at 100%, 125%, 150%, and 200% display scaling.</p>
<div id="tables"></div>
<script>
const icons = /*ICONS*/;
const ratio = window.devicePixelRatio || 1;
function canvas(icon, zoom) {
  const c = document.createElement("canvas");
  c.width = icon.size; c.height = icon.size;
  const css = zoom ? icon.size * zoom : icon.size / ratio;
  c.style.width = css + "px"; c.style.height = css + "px";
  const context = c.getContext("2d");
  const image = context.createImageData(icon.size, icon.size);
  icon.pixels.forEach((p, i) => {
    const a = p >>> 24;
    const un = v => a ? Math.min(255, Math.round(v * 255 / a)) : 0;
    image.data[i * 4] = un((p >>> 16) & 255);
    image.data[i * 4 + 1] = un((p >>> 8) & 255);
    image.data[i * 4 + 2] = un(p & 255);
    image.data[i * 4 + 3] = a;
  });
  context.putImageData(image, 0, 0);
  return c;
}
const scales = [...new Set(icons.map(i => i.scale))];
const states = [...new Set(icons.map(i => i.state))];
for (const theme of ["light", "dark"]) {
  const table = document.createElement("table");
  const head = table.insertRow();
  head.insertCell().outerHTML = `<th>${theme} taskbar</th>`;
  for (const s of scales) {
    const size = icons.find(i => i.scale === s).size;
    head.insertCell().outerHTML = `<th>${s}% (${size}px)</th>`;
  }
  for (const state of states) {
    for (const badge of [false, true]) {
      const row = table.insertRow();
      const label = row.insertCell();
      label.className = "label";
      label.textContent = state + (badge ? " + check" : "");
      for (const s of scales) {
        const icon = icons.find(i => i.theme === theme && i.state === state && i.badge === badge && i.scale === s);
        const cell = row.insertCell();
        cell.className = theme;
        const pair = document.createElement("div");
        pair.className = "pair";
        pair.append(canvas(icon, 0), canvas(icon, 6));
        cell.append(pair);
      }
    }
  }
  document.getElementById("tables").append(table);
}
</script>
</body>
</html>
"#;
