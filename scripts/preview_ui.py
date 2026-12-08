"""Render rust/assets/{hud,settings}.html to PNG with the bundled fonts, via headless Chrome.

Usage: python scripts/preview_ui.py hud|settings OUT.png [WIDTHxHEIGHT] [--js "JS to run before capture"]
The page runs in standalone preview mode (no host IPC), so its own demo state is shown.
"""
import base64, pathlib, subprocess, sys, tempfile, time

ROOT = pathlib.Path(__file__).resolve().parents[1]
ASSETS = ROOT / "rust" / "assets"
CHROME = [r"C:\Program Files\Google\Chrome\Application\chrome.exe",
          r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
          r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe"]

def font_css() -> str:
    faces = [("Chakra Petch", "600", "chakra-petch-600.woff2"),
             ("Inter", "100 900", "inter-var.woff2"),
             ("JetBrains Mono", "400", "jetbrains-mono-400.woff2")]
    out = []
    for fam, w, f in faces:
        b = base64.b64encode((ASSETS / "fonts" / f).read_bytes()).decode()
        out.append(f"@font-face{{font-family:'{fam}';font-weight:{w};font-style:normal;font-display:block;"
                   f"src:url(data:font/woff2;base64,{b}) format('woff2');}}")
    return "".join(out)

def main() -> None:
    page, out = sys.argv[1], pathlib.Path(sys.argv[2]).resolve()
    size = sys.argv[3] if len(sys.argv) > 3 and "x" in sys.argv[3] else ("520x200" if page == "hud" else "1180x760")
    js = sys.argv[sys.argv.index("--js") + 1] if "--js" in sys.argv else ""
    html = (ASSETS / f"{page}.html").read_text(encoding="utf-8").replace("/*LD_FONTS*/", font_css(), 1)
    if js:
        html = html.replace("</body>", f"<script>setTimeout(function(){{{js}}}, 300);</script></body>", 1)
    tmp = pathlib.Path(tempfile.mkdtemp(prefix="ld-preview-"))
    (tmp / "page.html").write_text(html, encoding="utf-8")
    chrome = next(c for c in CHROME if pathlib.Path(c).exists())
    w, h = size.split("x")
    subprocess.run([chrome, "--headless=new", "--disable-gpu", "--hide-scrollbars",
                    f"--user-data-dir={tmp / 'profile'}", f"--window-size={w},{h}",
                    "--virtual-time-budget=2500", "--default-background-color=07070BFF",
                    f"--screenshot={out}", (tmp / "page.html").as_uri()],
                   check=True, timeout=60, capture_output=True)
    print(out)

if __name__ == "__main__":
    main()
