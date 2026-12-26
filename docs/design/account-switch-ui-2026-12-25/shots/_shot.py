import asyncio, pathlib, sys
from playwright.async_api import async_playwright

BASE = pathlib.Path(__file__).resolve().parent.parent
OUT = BASE / "shots"
url = BASE.joinpath("index.html").as_uri() + "?clean=1"

CASES = [
    ("A", "settings", False, "01-方向A-设置页.png"),
    ("A", "popup",    False, "02-方向A-头像弹窗.png"),
    ("B", "settings", False, "03-方向B-设置页.png"),
    ("B", "popup",    False, "04-方向B-头像弹层.png"),
    ("C", "settings", False, "05-方向C-地址账号双栏.png"),
    ("C", "popup",    False, "06-方向C-头像弹层.png"),
    ("A", "settings", True,  "07-方向A-受限账号视角.png"),
]

async def main():
    async with async_playwright() as p:
        browser = await p.chromium.launch(executable_path=r"C:\Program Files\Google\Chrome\Application\chrome.exe")
        page = await browser.new_page(viewport={"width": 1120, "height": 700}, device_scale_factor=1.5)
        for d, scene, limited, name in CASES:
            h = f"{d}/{scene}" + ("?limited=1" if limited else "")
            await page.goto(url + "#" + h)
            await page.wait_for_timeout(450)
            await page.evaluate("document.fonts && document.fonts.ready")
            el = await page.query_selector(".window")
            await el.screenshot(path=str(OUT / name))
            print("saved", name)
        await browser.close()

asyncio.run(main())