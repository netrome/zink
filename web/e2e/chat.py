"""The web shell, end to end: two browsers (separate profiles, so separate
keys and stores) set up a profile on one relay, add each other, and exchange
a message each way without a reload. Bob adds alice by pointing his camera
at her code: Chromium plays a video file as the camera, and the file is a
picture of the code alice's own page drew. Then one opens a second tab,
which must refuse to run. Driven over WebDriver; run by web/e2e/run.sh.

usage: chat.py <chromedriver-url> <app-url> <relay-spec> <work-dir>
"""

import base64
import json
import os
import sys
import time
import urllib.error
import urllib.request

DRIVER, APP, RELAY, WORK = sys.argv[1:5]

# A camera that needs no hardware and asks no permission. Without a file it
# shows Chromium's test pattern, which holds no code.
FAKE_CAMERA = ["--use-fake-device-for-media-stream", "--use-fake-ui-for-media-stream"]
CAMERA_SIZE = (640, 480)


def webdriver(method, path, body=None):
    request = urllib.request.Request(
        DRIVER + path,
        method=method,
        data=None if body is None else json.dumps(body).encode(),
        headers={"content-type": "application/json"},
    )
    try:
        return json.loads(urllib.request.urlopen(request, timeout=60).read())["value"]
    except urllib.error.HTTPError as error:
        sys.exit("webdriver: " + error.read().decode()[:400])


class Browser:
    """One headless browser with its own profile, on the app."""

    def __init__(self, name, camera_shows=None):
        self.name = name
        args = ["--headless=new", "--disable-gpu", "--window-size=420,860", *FAKE_CAMERA]
        if camera_shows:
            args.append("--use-file-for-fake-video-capture=" + camera_shows)
        chrome = {"args": args}
        capabilities = {"alwaysMatch": {"goog:chromeOptions": chrome}}
        self.session = webdriver("POST", "/session", {"capabilities": capabilities})["sessionId"]
        webdriver("POST", f"/session/{self.session}/url", {"url": APP})

    def js(self, script, *args):
        body = {"script": script, "args": list(args)}
        return webdriver("POST", f"/session/{self.session}/execute/sync", body)

    def js_async(self, script, *args):
        """`script` reports its result by calling its last argument."""
        body = {"script": script, "args": list(args)}
        return webdriver("POST", f"/session/{self.session}/execute/async", body)

    def text(self):
        return self.js("return document.body.innerText")

    def fail(self, what):
        sys.exit(f"[{self.name}] {what}; the page says:\n{self.text()}")

    def wait_for(self, needle, seconds=30):
        deadline = time.time() + seconds
        while time.time() < deadline:
            if needle in self.text():
                return
            time.sleep(0.2)
        self.fail(f"never showed {needle!r}")

    def click(self, label, selector="button"):
        clicked = self.js(
            "const hit = [...document.querySelectorAll(arguments[1])].reverse()"
            ".find(e => e.innerText && e.innerText.trim() === arguments[0]);"
            "if (!hit) return false; hit.click(); return true;",
            label,
            selector,
        )
        if not clicked:
            self.fail(f"has no {selector} reading {label!r}")

    def fill(self, placeholder, value):
        filled = self.js(
            "const el = [...document.querySelectorAll('input,textarea')]"
            ".find(e => (e.placeholder || '').includes(arguments[0]));"
            "if (!el) return false;"
            "const proto = el.tagName === 'TEXTAREA'"
            " ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;"
            "Object.getOwnPropertyDescriptor(proto, 'value').set.call(el, arguments[1]);"
            "el.dispatchEvent(new Event('input', {bubbles: true})); return true;",
            placeholder,
            value,
        )
        if not filled:
            self.fail(f"has no input {placeholder!r}")

    def wait_until(self, script, what, seconds=30):
        deadline = time.time() + seconds
        while time.time() < deadline:
            if self.js(script):
                return
            time.sleep(0.2)
        self.fail(what)

    def film_code(self, path):
        """Write the QR code on screen to `path` as a video a camera could
        have taken of it: the code on a white wall, a little off-centre."""
        width, height = CAMERA_SIZE
        luma = self.js_async(
            "const [width, height, done] = arguments;"
            "const svg = document.querySelector('#qr svg');"
            "const xml = new XMLSerializer().serializeToString(svg);"
            "const picture = new Image();"
            "picture.onload = () => {"
            "  const canvas = document.createElement('canvas');"
            "  canvas.width = width; canvas.height = height;"
            "  const pen = canvas.getContext('2d');"
            "  pen.fillStyle = '#fff'; pen.fillRect(0, 0, width, height);"
            "  pen.drawImage(picture, 150, 40, 400, 400);"
            "  const rgba = pen.getImageData(0, 0, width, height).data;"
            "  let grey = '';"
            "  for (let i = 0; i < rgba.length; i += 4) grey += String.fromCharCode(rgba[i]);"
            "  done(btoa(grey));"
            "};"
            "picture.src = 'data:image/svg+xml;base64,' + btoa(xml);",
            width,
            height,
        )
        # YUV4MPEG2, 4:2:0: a brightness plane, then two colour planes at a
        # quarter of its size, held at grey.
        colour = bytes([128]) * (width * height // 2)
        frame = b"FRAME\n" + base64.b64decode(luma) + colour
        with open(path, "wb") as video:
            video.write(f"YUV4MPEG2 W{width} H{height} F10:1 Ip A1:1 C420jpeg\n".encode())
            video.write(frame * 10)

    def set_up(self, name, film_code_to=None):
        """First run: name, relay, done. Returns this device's `ZINK:` code."""
        self.wait_for("continue")
        self.fill("your name", name)
        self.click("continue")
        self.wait_for("your relay")
        self.fill("paste a relay code", RELAY)
        self.click("add relay")
        self.click("finish setup")
        self.wait_for("you're all set")
        self.wait_for("ZINK:")
        code = self.js(
            "return [...document.querySelectorAll('#record-text')]"
            ".map(e => e.innerText).find(t => t.startsWith('ZINK:'))"
        )
        if film_code_to:
            self.film_code(film_code_to)
        self.click("start chatting")
        self.wait_for("+ new chat")
        return code

    def add_contact(self, code, name):
        self.click("People")
        self.wait_for("+ add contact")
        self.click("+ add contact")
        self.fill("paste their code", code)
        self.click("add from pasted text")
        self.wait_for("added " + name)

    def scan_contact(self, name):
        self.click("People")
        self.wait_for("+ add contact")
        self.click("+ add contact")
        self.click("scan QR")
        self.wait_for("added " + name)
        self.camera_must_be_off()

    def camera_must_be_off(self):
        self.wait_until(
            "return !document.querySelector('video')"
            " && !document.documentElement.classList.contains('scanning')",
            "left the camera preview up",
            seconds=5,
        )

    def open_second_tab(self):
        self.js("window.open(location.href, '_blank'); return true")
        time.sleep(2)
        handles = webdriver("GET", f"/session/{self.session}/window/handles")
        webdriver("POST", f"/session/{self.session}/window", {"handle": handles[-1]})

    def quit(self):
        webdriver("DELETE", f"/session/{self.session}")


# Given: alice, set up on the relay, and a camera's view of her code
alice = Browser("alice")
alice_on_camera = os.path.join(WORK, "alice.y4m")
alice.set_up("alice", film_code_to=alice_on_camera)

# When: bob, set up too, scans it
bob = Browser("bob", camera_shows=alice_on_camera)
bob_code = bob.set_up("bob")
bob.scan_contact("alice")

# Then: she is his contact, and the camera is off again
print("ok: a contact added by scanning their code")

# And: a scan that sees no code runs until it is cancelled, quietly
alice.click("People")
alice.wait_for("+ add contact")
alice.click("+ add contact")
alice.click("scan QR")
alice.wait_until(
    "const v = document.querySelector('video'); return !!v && v.videoWidth > 0",
    "never showed the camera",
)
time.sleep(1)
alice.click("cancel", selector=".scan-overlay button")
alice.camera_must_be_off()
if "❌" in alice.text():
    alice.fail("a cancelled scan reported an error")
alice.click("cancel")
print("ok: a scan cancelled without a fuss")

# Given: alice holds bob's code too
alice.add_contact(bob_code, "bob")

# When: alice starts a chat with bob
alice.click("Chats")
alice.wait_for("+ new chat")
alice.click("+ new chat")
alice.wait_for("next")
alice.click("bob", selector="main *")
alice.click("next")
alice.fill("message", "hello bob, from a browser")
alice.click("send")

# Then: it reaches bob's open app live, and his reply reaches hers
bob.click("Chats")
bob.wait_for("hello bob, from a browser")
bob.js("document.querySelector('.row').click()")
bob.wait_for("‹ chats")
bob.fill("message", "hi alice, got it")
bob.click("send")
alice.wait_for("hi alice, got it")
print("ok: a message each way, live")

# And: a second tab on the same profile refuses to run
alice.open_second_tab()
alice.wait_for("zink is open elsewhere", seconds=10)
print("ok: the second tab stood down")

alice.quit()
bob.quit()
