import asyncio, pathlib
from playwright.async_api import async_playwright

BASE = pathlib.Path(__file__).resolve().parent.parent
OUT = BASE / "shots"
url = BASE.joinpath("android.html").as_uri() + "?clean=1"

CASES = [
    ("workbench", "android-01-工作台头像入口.png"),
    ("sheet",     "android-02-账号底部抽屉.png"),
    ("settings",  "android-03-设置账号页.png"),
    ("limited",   "android-04-受限账号设置页.png"),
    ("fullpage",  "android-05-备选全屏切换页.png"),
]

async def main():
    async with async_playwright() as p:
        browser = await p.chromium.launch(executable_path=r"C:\Program Files\Google\Chrome\Application\chrome.exe")
        page = await browser.new_page(viewport={"width": 390, "height": 844}, device_scale_factor=2)
        for screen, name in CASES:
            await page.goto("about:blank")
            await page.goto(url + "#" + screen)
            await page.evaluate("state.screen = %r; render();" % screen)
            await page.wait_for_timeout(350)
            el = await page.query_selector(".phone")
            await el.screenshot(path=str(OUT / name))
            print("saved", name)
        await browser.close()

asyncio.run(main())