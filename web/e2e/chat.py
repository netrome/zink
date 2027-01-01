"""The web shell, end to end: two browsers (separate profiles, so separate
keys and stores), each other's contact, exchange a message each way without
a reload, and see each other's online marker come and go. Alice sets up on
two relays, one of which gives nobody else a mailbox. Bob knows no relay:
he sets up by pointing his camera at alice's
code (Chromium plays a video file as the camera, and the file is a picture
of the code alice's own page drew) and taking the offer to use her relays —
one lets him in, one refuses, and she is his first contact. Carol has
only a link alice sent her: it opens the app on one screen, name and join,
and then on a chat with alice. Once set up she adds bob from his link, and
is asked first. Then a second bob: alice is asked who he is, keeps both apart
by key, and deletes him again.

Then the app as an installed thing: its service worker holds a copy of it,
shows its notifications, picks up a new deploy on the launch after it has
downloaded, and starts with the host gone. Last, a second tab must refuse
to run. Driven over WebDriver; run by web/e2e/run.sh.

<work-dir> holds `host/app/`, the directory the app is served from, and
`app-host.pid`, the server's process id.

usage: chat.py <chromedriver-url> <app-url> <relay-spec> <work-dir> <closed-relay-spec>
"""

import base64
import json
import glob
import os
import signal
import sys
import time
import urllib.error
import urllib.request

DRIVER, APP, RELAY, WORK, CLOSED_RELAY = sys.argv[1:6]
# The relays as the settings page lists them: by host.
RELAY_NAME, CLOSED_RELAY_NAME = (
    spec.split("#")[1].removeprefix("http://") for spec in (RELAY, CLOSED_RELAY)
)

# A camera that needs no hardware and asks no permission. Without a file it
# shows Chromium's test pattern, which holds no code.
FAKE_CAMERA = ["--use-fake-device-for-media-stream", "--use-fake-ui-for-media-stream"]
CAMERA_SIZE = (640, 480)
APP_DIR = os.path.join(WORK, "host", "app")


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

    def __init__(self, name, camera_shows=None, at=APP):
        self.name = name
        args = ["--headless=new", "--disable-gpu", "--window-size=420,860", *FAKE_CAMERA]
        if camera_shows:
            args.append("--use-file-for-fake-video-capture=" + camera_shows)
        chrome = {"args": args}
        capabilities = {"alwaysMatch": {"goog:chromeOptions": chrome}}
        self.session = webdriver("POST", "/session", {"capabilities": capabilities})["sessionId"]
        webdriver("POST", f"/session/{self.session}/url", {"url": at})

    def js(self, script, *args):
        body = {"script": script, "args": list(args)}
        return webdriver("POST", f"/session/{self.session}/execute/sync", body)

    def js_async(self, script, *args):
        """`script` reports its result by calling its last argument."""
        body = {"script": script, "args": list(args)}
        return webdriver("POST", f"/session/{self.session}/execute/async", body)

    def awaited(self, expression):
        """The value of a JavaScript expression, once any promise settles."""
        return self.js_async(
            "const done = arguments[arguments.length - 1];"
            f"(async () => ({expression}))().then(done, e => done('threw: ' + e));"
        )

    def wait_until_awaited(self, expression, what, seconds=30):
        deadline = time.time() + seconds
        while time.time() < deadline:
            if self.awaited(expression) is True:
                return
            time.sleep(0.2)
        self.fail(what)

    def resize(self, height):
        webdriver("POST", f"/session/{self.session}/window/rect", {"width": 420, "height": height})

    def back(self):
        """The browser's own back button."""
        webdriver("POST", f"/session/{self.session}/back", {})

    def reload(self):
        webdriver("POST", f"/session/{self.session}/refresh", {})

    def allow_notifications(self):
        body = {"cmd": "Browser.grantPermissions", "params": {"permissions": ["notifications"]}}
        webdriver("POST", f"/session/{self.session}/goog/cdp/execute", body)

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
            # A row says more after its name, on a line of its own.
            ".find(e => (e.innerText || '').trim().split('\\n')[0] === arguments[0]"
            " || e.getAttribute('aria-label') === arguments[0]);"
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

    def pick_photo(self, *stripes):
        """Choose a picture in the page's file input, of square upright
        `stripes` side by side, and wait for the crop sheet."""
        picked = self.js_async(
            "const [stripes, done] = arguments;"
            "const input = document.querySelector('input[type=file]');"
            "if (!input) return done(false);"
            "const canvas = document.createElement('canvas');"
            "canvas.width = 300 * stripes.length; canvas.height = 300;"
            "const pen = canvas.getContext('2d');"
            "stripes.forEach((colour, at) => {"
            "  pen.fillStyle = colour; pen.fillRect(300 * at, 0, 300, 300);"
            "});"
            "canvas.toBlob(blob => {"
            "  const files = new DataTransfer();"
            "  files.items.add(new File([blob], 'photo.png', {type: 'image/png'}));"
            "  input.files = files.files;"
            "  input.dispatchEvent(new Event('change', {bubbles: true}));"
            "  done(true);"
            "});",
            stripes,
        )
        if not picked:
            self.fail("has no file input")
        self.wait_until("return !!document.querySelector('.crop-frame canvas')", "did not offer to crop")

    def use_photo(self, shown_at="img.portrait"):
        self.click("use photo")
        self.wait_until("return !document.querySelector('.crop-frame')", "kept the crop sheet up")
        self.wait_until(f"return !!document.querySelector('{shown_at}')", "did not show the photo")

    def drag_photo(self, frames):
        """Drag the picture in the crop sheet sideways with a finger, by
        this many times the frame's width."""
        left, top, side = self.js(
            "const { left, top, width } ="
            " document.querySelector('.crop-frame canvas').getBoundingClientRect();"
            "return [left, top, width];"
        )
        start = left + side * (0.1 if frames > 0 else 0.9)

        def move(x, duration):
            at = {"x": round(x), "y": round(top + side / 2)}
            return {"type": "pointerMove", "duration": duration, "origin": "viewport", **at}

        finger = {
            "type": "pointer",
            "id": "finger",
            "parameters": {"pointerType": "touch"},
            "actions": [
                move(start, 0),
                {"type": "pointerDown", "button": 0},
                move(start + side * frames, 200),
                {"type": "pointerUp", "button": 0},
            ],
        }
        webdriver("POST", f"/session/{self.session}/actions", {"actions": [finger]})

    def portrait(self):
        """The photo on the page: its width, height, and the colours at its
        left edge, middle and right edge, each named by its strongest part."""
        return self.js_async(
            "const done = arguments[arguments.length - 1];"
            "const photo = document.querySelector('img.portrait');"
            "photo.decode().then(() => {"
            "  const [width, height] = [photo.naturalWidth, photo.naturalHeight];"
            "  const canvas = document.createElement('canvas');"
            "  canvas.width = width; canvas.height = height;"
            "  const pen = canvas.getContext('2d');"
            "  pen.drawImage(photo, 0, 0);"
            "  const colour = x => {"
            "    const rgb = [...pen.getImageData(x, height / 2, 1, 1).data].slice(0, 3);"
            "    return ['red', 'lime', 'blue'][rgb.indexOf(Math.max(...rgb))];"
            "  };"
            "  done([width, height, colour(2), colour(width / 2), colour(width - 3)]);"
            "}, e => done('threw: ' + e));"
        )

    def portrait_must_be(self, *expected):
        found = self.portrait()
        if found != list(expected):
            self.fail(f"has a photo of {found}, not {list(expected)}")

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
        write_video(path, base64.b64decode(luma))

    def set_up(self, name, relays=(), film_code_to=None, scan_friend=None, with_photo=False):
        """First run: name, relays, done. The photo is the left end of a
        wide red, lime and blue picture. The relays are `relays`, or those
        of the friend whose code the camera shows, as far as they will have
        us. Returns this device's `ZINK:` code."""
        self.wait_for("continue")
        self.fill("your name", name)
        if with_photo:
            self.pick_photo("red", "lime", "blue")
            self.drag_photo(0.8)
            self.drag_photo(0.8)
            self.use_photo(shown_at="img.avatar-lg")
        self.click("continue")
        self.wait_for("your relay")
        for relay in relays:
            self.fill("paste a relay code", relay)
            self.click("add")
        if scan_friend:
            self.click("scan a code")
            self.wait_for(f"start on {scan_friend}'s relay?")
            self.camera_must_be_off()
            self.click("use their relay")
            self.wait_for(f"{scan_friend} will be in your people")
            self.must_show_own_key()
        self.click("finish setup")
        self.wait_for("you're all set")
        self.wait_for("ZINK:")
        code = self.js(
            "return [...document.querySelectorAll('#record-text')]"
            ".map(e => e.innerText).find(t => t.startsWith('ZINK:'))"
        )
        if film_code_to:
            self.film_code(film_code_to)
        if scan_friend:
            return code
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

    def open_person(self, name):
        """The page of the contact whose row on People mentions `name`."""
        self.wait_until(
            "const row = [...document.querySelectorAll('.row')]"
            f".find(e => e.innerText.includes({json.dumps(name)}));"
            "if (!row) return false; row.click(); return true;",
            f"does not list {name}",
        )
        self.wait_for("shared with friends")

    def invite_link(self):
        """The invite link on this user's own page."""
        return self.copied("copy invite link")

    def my_code(self):
        """This device's `ZINK:` code, from the same page."""
        return self.copied("copy code")

    def copied(self, label):
        """What the button `label` on the user's code page copies. Headless
        browsers have no clipboard to read back, so it is caught on the way."""
        self.click("Me")
        self.wait_for("show my code")
        self.click("show my code")
        self.wait_for(label)
        self.js(
            "window.copied = null;"
            "navigator.clipboard.writeText = async text => { window.copied = text; };"
        )
        self.click(label)
        self.wait_until("return window.copied !== null", "copied nothing")
        return self.js("return window.copied")

    def must_take_taps(self, name):
        """`click` goes straight to the button; a finger gets whatever lies
        on top of it."""
        missed = self.js(
            "const button = document.querySelector(`button[aria-label=${arguments[0]}]`);"
            "const { left, top, width, height } = button.getBoundingClientRect();"
            "return [0.1, 0.5, 0.9].filter(part => !button.contains("
            "document.elementFromPoint(left + width / 2, top + height * part)));",
            name,
        )
        if missed:
            self.fail(f"has something lying over its {name} button, at {missed} of its height")

    def open_settings(self):
        self.click("Me")
        self.wait_for("show my code")
        self.must_take_taps("settings")
        self.click("settings")
        self.wait_for("your relays")

    def address_must_be_bare(self):
        """An invite link's code is gone from the address bar once read."""
        if self.js("return location.href") != APP:
            self.fail("kept the invite in its address: " + self.js("return location.href"))

    def must_show_own_key(self):
        """Turned away by a relay, a newcomer needs the key its operator
        would have to let in."""
        self.wait_for("its operator has this device's key")
        shown = self.js(
            "return [...document.querySelectorAll('#record-text')]"
            ".some(e => /^[0-9a-f]{64}$/.test(e.innerText.trim()))"
        )
        if not shown:
            self.fail("did not show its key after a relay refused it")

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



def write_video(path, luma):
    """One still picture, given by its brightness, as a video a camera could
    have taken: YUV4MPEG2, 4:2:0, so a brightness plane, then two colour
    planes at a quarter of its size, held at grey."""
    width, height = CAMERA_SIZE
    frame = b"FRAME\n" + luma + bytes([128]) * (width * height // 2)
    with open(path, "wb") as video:
        video.write(f"YUV4MPEG2 W{width} H{height} F10:1 Ip A1:1 C420jpeg\n".encode())
        video.write(frame * 10)


def film_relay_code(log, path):
    """Write the first QR code a relay printed to its log, two modules to a
    character, to `path` as a video."""
    # Which modules, upper and lower, a character fills.
    halves = {" ": (0, 0), "▀": (1, 0), "▄": (0, 1), "█": (1, 1)}
    with open(log) as lines:
        lines = iter(lines)
        next(line for line in lines if "relay spec:" in line)
        rows = []
        for line in lines:
            line = line.rstrip("\n")
            if not line or set(line) - set(halves):
                break
            rows += [[halves[c][half] for c in line] for half in (0, 1)]
    width, height = CAMERA_SIZE
    scale = height // len(rows)
    luma = bytearray(b"\xff" * (width * height))
    paper = rows[0][0]
    for y in range(len(rows) * scale):
        for x in range(len(rows[0]) * scale):
            if rows[y // scale][x // scale] != paper:
                luma[y * width + x] = 0
    write_video(path, bytes(luma))


def short_key_of(code):
    """The device key a `ZINK:` code leads with, as the app abbreviates it:
    BORSH, so a two-byte version and a four-byte key count come first."""
    body = code.removeprefix("ZINK:")
    raw = base64.b32decode(body + "=" * (-len(body) % 8))
    return raw[6:38].hex()[:8]


# Given: alice, set up on two relays, and a camera's view of her code
alice = Browser("alice")
alice_on_camera = os.path.join(WORK, "alice.y4m")
alice_code = alice.set_up("alice", relays=[RELAY, CLOSED_RELAY], film_code_to=alice_on_camera)

# When: bob, who knows no relay, sets up from her code
bob = Browser("bob", camera_shows=alice_on_camera)
bob_code = bob.set_up("bob", scan_friend="alice")

# Then: he is on the relay that would have him and told about the other,
# and she is his contact
closed_url = CLOSED_RELAY.split("#")[1]
bob.wait_for("alice is in your people")
bob.click("start chatting")
bob.wait_for("+ new chat")
if f"{closed_url} refused" not in bob.text():
    bob.fail("was not told that a relay refused him")
bob.open_settings()
bob.wait_for(RELAY_NAME)
if bob.js(f"return [...document.querySelectorAll('.link-row')].some(e => e.innerText.includes({json.dumps(CLOSED_RELAY_NAME)}))"):
    bob.fail("kept a relay that refused him")
bob.click("People")
bob.wait_for("alice")
print("ok: set up from a friend's code, on the relay that would have him")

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

# And: so does one whose screen is left by the back button
alice.click("scan QR")
alice.wait_until("return !!document.querySelector('video')", "never showed the camera")
alice.back()
alice.wait_for("+ new chat")
alice.camera_must_be_off()
if "❌" in alice.text():
    alice.fail("a scan left behind reported an error")
alice.click("People")
alice.wait_for("scan QR")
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
bob.wait_until("return !!document.querySelector('.composer-row')", "did not open the chat")
bob.fill("message", "hi alice, got it")
bob.click("send")
alice.wait_for("hi alice, got it")
print("ok: a message each way, live")

# When: alice, in that chat, goes back, and back again from bob's page
alice.back()

# Then: she is on Chats, then on People, then on Chats
alice.wait_for("+ new chat")
alice.click("People")
alice.wait_for("+ add contact")
alice.open_person("bob")
alice.back()
alice.wait_for("+ add contact")
alice.back()
alice.wait_for("+ new chat")

# And: the page's own back button leaves no step behind for the browser's
alice.click("People")
alice.wait_for("+ add contact")
alice.open_person("bob")
alice.click("back")
alice.wait_for("+ add contact")
alice.back()
alice.wait_for("+ new chat")

print("ok: back goes back")

# Given: alice and bob, each other's contacts, both with the app in view
BOB_ONLINE = (
    "return [...document.querySelectorAll('.row')]"
    ".some(row => row.innerText.includes('bob') && !!row.querySelector('.online'))"
)

# When: alice looks at her people
alice.click("People")
alice.wait_for("+ add contact")

# Then: bob is marked online
alice.wait_until(BOB_ONLINE, "never showed bob as online")

# When: bob turns his online marker off
bob.open_settings()
bob.wait_for("online marker")
bob.js("document.querySelector('.tick input').click()")
bob.wait_for("your contacts see no dot for you")

# Then: it goes from alice's list without waiting out a timeout
alice.wait_until(BOB_ONLINE.replace("return ", "return !"), "kept showing bob as online", seconds=10)
print("ok: an online marker, shown and withdrawn")

# Given: alice on People, looking at some other window
alice.allow_notifications()
alice.click("People")
alice.wait_for("+ add contact")
alice.js("document.hasFocus = () => false")

# When: bob writes, and she taps the notification. (No driver can tap one,
# so the worker's own handler is run here, on the notification it shows.)
bob.click("Chats")
bob.wait_for("+ new chat")
bob.js("document.querySelector('.row').click()")
bob.wait_until("return !!document.querySelector('.composer-row')", "did not open the chat")
bob.fill("message", "look at this one")
bob.click("send")
NOTIFICATIONS = "(await (await navigator.serviceWorker.getRegistration()).getNotifications())"
alice.wait_until_awaited(
    f"{NOTIFICATIONS}.some(n => n.body === 'look at this one')", "was not notified of a message"
)
TAP = """(async (open_windows) => {
  const did = { opened: null, focused: false };
  const window_ = {
    postMessage: data => navigator.serviceWorker.dispatchEvent(new MessageEvent("message", { data })),
    focus: async () => { did.focused = true; },
  };
  const handlers = {};
  const worker = {
    addEventListener: (name, handler) => { handlers[name] = handler; },
    registration: { scope: location.href },
    clients: {
      matchAll: async () => open_windows ? [window_] : [],
      openWindow: async url => { did.opened = url; },
    },
  };
  new Function("self", await (await fetch("sw.js")).text())(worker);
  const [notification] = NOTIFICATIONS.filter(n => n.body === "look at this one");
  let done;
  handlers.notificationclick({
    notification: { data: notification.data, close: () => {} },
    waitUntil: promise => { done = promise; },
  });
  await done;
  return did;
})""".replace("NOTIFICATIONS", NOTIFICATIONS)
started_at = alice.awaited(f"{TAP}(false)")["opened"]
if not alice.awaited(f"{TAP}(true)")["focused"]:
    alice.fail("a tap did not bring the app forward")

# Then: she is in that chat, and back leads to Chats
alice.wait_for("look at this one")
alice.wait_for("hi alice, got it")
alice.back()
alice.wait_for("+ new chat")

# When: a tap starts the app instead
alice.js("location.href = 'about:blank'")
webdriver("POST", f"/session/{alice.session}/url", {"url": started_at})

# Then: it starts in that chat, with Chats behind it
alice.wait_for("hi alice, got it")
alice.address_must_be_bare()
alice.back()
alice.wait_for("+ new chat")
alice.js("(async () => { for (const n of " + NOTIFICATIONS + ") n.close(); })()")
print("ok: a tapped notification opens its chat, in the running app and at its start")

# Given: alice's invite link, as her own page shows it
alice_link = alice.invite_link()
if alice_link != APP + "#" + alice_code:
    alice.fail(f"offers {alice_link!r} as her invite link")

# When: carol, who has never run the app, opens it
carol = Browser("carol", at=alice_link)

# Then: one screen names alice and her relays, and the link's code has
# left the address bar
carol.wait_for("alice invited you")
carol.address_must_be_bare()
for held_at in (RELAY.split("#")[1], closed_url):
    if held_at not in carol.text():
        carol.fail(f"did not say her messages would be held at {held_at}")

# When: she gives a name and joins
carol.fill("your name", "carol")
carol.click("join")

# Then: she is in a chat with alice, ready to type, told of the relay that
# refused her, and her first message arrives
carol.wait_for("your first message starts a new conversation with alice")
carol.wait_until(
    "return document.activeElement.placeholder === 'message'",
    "did not put the cursor in the message box",
    seconds=5,
)
if f"{closed_url} refused" not in carol.text():
    carol.fail("was not told that a relay refused her")
carol.fill("message", "hello alice, carol here")
carol.click("send")
alice.click("Chats")
alice.wait_for("hello alice, carol here")
print("ok: joined from an invite link, straight into a chat")

# When: carol, now set up, opens bob's link in the running app
carol.js("location.href = arguments[0]", bob.invite_link())

# Then: she is asked before he is added
carol.wait_for("add bob?")
carol.address_must_be_bare()
if "added bob" in carol.text():
    carol.fail("added someone because a link said so")
carol.click("add to my people")
carol.wait_for("added bob")
carol.back()
carol.wait_for("+ new chat")
print("ok: an invite link asked before adding")

# When: bob adds carol, and tells friends her name and his photo of her
bob.js("location.href = arguments[0]", carol.invite_link())
bob.wait_for("add carol?")
bob.click("add to my people")
bob.wait_for("added carol")
bob.click("People")
bob.wait_for("+ add contact")
bob.open_person("carol")
bob.click("edit")
bob.wait_for("only you see this")
bob.pick_photo("purple")
bob.use_photo()
bob.click("save")
bob.wait_for("shared with friends")
bob.click("shared with friends")
bob.wait_for("your photo of them")
bob.js("document.querySelector('.tick input').click()")
bob.wait_for("sharing the name")
bob.js("[...document.querySelectorAll('.tick input')].at(-1).click()")
bob.wait_for("sharing the photo")

# And: alice, to whom carol is a stranger who wrote, looks at who that is
alice.click("Chats")
alice.wait_for("who is this?")
alice.click("who is this?")

# Then: the page says so, has nothing to edit, and has asked nobody yet
alice.wait_for("not a contact")
alice.wait_for("ask them who they are")
if "carol" in alice.text():
    alice.fail("knew carol's name before asking anyone")
if alice.js("return !!document.querySelector('[aria-label=edit]')"):
    alice.fail("offers to edit a stranger")

# And: the pages under it are there, without the acts that need a contact
alice.click("device")
alice.wait_for("fingerprint")
if "this key isn't them anymore" in alice.text():
    alice.fail("offers a contact's acts on a stranger's device")
alice.back()
alice.wait_for("not a contact")
alice.click("what friends say")
alice.wait_for("what friends tell you")
if "what you share" in alice.text():
    alice.fail("offers to share a stranger with friends")
alice.back()
alice.wait_for("not a contact")

# When: she ignores carol, then asks her friends and carol after all, and
# adds her
alice.click("ignore")
alice.wait_for("ignored")
alice.wait_until(
    "return ![...document.querySelectorAll('button')].some(b => b.innerText === 'ignore')",
    "still offers to ignore an ignored stranger",
)
alice.click("ask all my contacts")
alice.wait_for("1 answer(s)")
alice.click("ask them who they are")
alice.wait_for("they answered")
alice.wait_for("add as contact")
alice.click("add as contact")

# Then: the same page is a contact's, and leads back to the chats
alice.wait_for("added carol")
alice.wait_for("shared with friends")
if "not a contact" in alice.text():
    alice.fail("still calls carol a stranger")

# And: bob's answer, the name he shares, is kept there
alice.click("shared with friends")
alice.wait_for("what friends tell you")
alice.wait_for("“carol”")
alice.click("bob")
alice.wait_for("what bob says")
alice.wait_for("in bob's words")
alice.wait_until(
    "return !!document.querySelector('.panel img.portrait')", "does not show bob's photo of carol"
)
print("ok: a stranger looked at, ignored, asked and added, with a friend's word on her")

# When: she asks carol about bob, whom she added herself
alice.click("People")
alice.wait_for("+ add contact")
alice.open_person("bob")
alice.click("shared with friends")
alice.wait_for("nobody has told you anything about them yet")
alice.click("ask a friend")
alice.wait_until(
    "return [...document.querySelectorAll('.link-row')].map(e => e.innerText.trim()).join() === 'carol'",
    "does not offer carol, and only carol, to ask about bob",
)
alice.click("carol")
alice.wait_for("carol hasn't told you anything about them")
alice.click("ask carol")

# Then: carol knows him, and has shared nothing yet
alice.wait_for("carol knows them, but shares no name or photo")

# When: carol shares a name for him, and alice asks again
carol.click("People")
carol.wait_for("+ add contact")
carol.open_person("bob")
carol.click("shared with friends")
carol.wait_for("what you share")
carol.js("document.querySelector('.tick input').click()")
carol.wait_for("sharing the name")
alice.click("ask again")

# Then: she sees him in carol's words, beside her own
alice.wait_for("in carol's words")
alice.wait_for("to you they are “bob”")
print("ok: a friend asked about a contact for the first time")

# When: she messages carol from her page
alice.click("People")
alice.wait_for("+ add contact")
alice.open_person("carol")
alice.click("message")

# Then: it is the chat they already have
alice.wait_for("hello alice, carol here")
carol.quit()

# When: carol is gone, and alice asks her about bob again
alice.click("People")
alice.wait_for("+ add contact")
alice.open_person("bob")
alice.click("shared with friends")
alice.wait_for("“bob”")
alice.click("carol")
alice.wait_for("in carol's words")
alice.click("ask again")

# Then: she is told so, and keeps what carol said before
alice.wait_for("carol can't be reached right now")
alice.wait_for("in carol's words")
print("ok: a friend who cannot be reached is not taken for one with no answer")

# Given: another bob
namesake = Browser("the other bob")
namesake_code = namesake.set_up("bob", relays=[RELAY])
namesake.quit()
short_key = short_key_of(namesake_code)

# When: alice, who has a bob, adds him
alice.click("People")
alice.wait_for("+ add contact")
alice.click("+ add contact")
alice.fill("paste their code", namesake_code)
alice.click("add from pasted text")

# Then: she is asked who he is, and can have both, told apart by key
alice.wait_for("you already have a bob. is this someone new?")
if "added bob" in alice.text():
    alice.fail("added a second bob without asking")
alice.wait_for("another device of bob")
alice.click("someone new")
alice.wait_for(f"added bob ({short_key})")
alice.wait_for(short_key_of(bob_code))
print("ok: a second bob, asked about and told apart")

# When: she asks the first bob about the second, whom he has never met
NEW_BOB = f"[...document.querySelectorAll('.row')].find(e => e.innerText.includes('{short_key}'))"
alice.wait_until(f"return !!{NEW_BOB}", "does not list the second bob")
alice.js(f"{NEW_BOB}.click()")
alice.wait_for("shared with friends")
alice.click("shared with friends")
alice.wait_for("ask a friend")
alice.click("ask a friend")
first_bob = f"bob ({short_key_of(bob_code)})"
alice.wait_for(first_bob)
alice.click(first_bob)
alice.wait_for(f"ask {first_bob}")
alice.click(f"ask {first_bob}")

# Then: he has no answer
alice.wait_for("had no answer")
alice.click("People")
alice.wait_for("+ add contact")

# When: she marks the new one's key as not his any more, on its device page
alice.wait_until(f"return !!{NEW_BOB}", "does not list the second bob")
alice.js(f"{NEW_BOB}.click()")
alice.wait_for("shared with friends")
alice.click("device")
alice.wait_for("fingerprint")
alice.wait_for(RELAY)
alice.click("this key isn't them anymore")
alice.click("⚠ confirm — this key isn't them")
alice.wait_for("disavowed by you")
alice.click("back")

# Then: the front of his page says so
alice.wait_for("shared with friends")
alice.wait_for("disavowed by you")

# When: she deletes him
alice.click("more")
alice.wait_for("delete contact")
alice.click("delete contact")
alice.wait_for("confirm — delete them from this device")
alice.click("⚠ confirm — delete them from this device")

# Then: the first bob is left, plainly bob again
alice.wait_for("deleted — your chats with them stay")
alice.wait_for("+ add contact")
alice.wait_until(
    "const bobs = [...document.querySelectorAll('.row')].filter(e => e.innerText.includes('bob'));"
    f"return bobs.length === 1 && !bobs[0].innerText.includes('{short_key_of(bob_code)}')",
    "did not go back to one plain bob",
)
print("ok: a contact deleted from their page")

# When: alice edits bob's name and photo from his page
alice.open_person("bob")
alice.click("edit")
alice.wait_for("only you see this")
alice.fill("name", "robert")
alice.pick_photo("teal")
alice.use_photo()
alice.click("save")

# Then: his page has both, and still says what he calls himself
alice.wait_for("calls themself “bob”")
alice.wait_for("robert")
alice.wait_until("return !!document.querySelector('img.portrait')", "lost bob's new photo")

# When: she starts another edit and goes back instead
alice.click("edit")
alice.wait_for("only you see this")
alice.fill("name", "bobby")
alice.back()

# Then: nothing changed, and back from his page is People
alice.wait_for("shared with friends")
if "bobby" in alice.text():
    alice.fail("saved an edit that was abandoned")
alice.back()
alice.wait_for("+ add contact")

# When: she edits her own profile, from the same button
alice.click("Me")
alice.wait_for("show my code")
alice.click("edit")
alice.wait_for("your contacts see this")
alice.fill("name", "alicia")
alice.fill("phone, laptop", "tablet")

# And: picks a wide picture, which starts on its middle
alice.pick_photo("red", "lime", "blue")
alice.use_photo()
alice.portrait_must_be(256, 256, "lime", "lime", "lime")

# And: picks it again, thinks better of it, and the photo stays
alice.pick_photo("red", "lime", "blue")
alice.drag_photo(-0.8)
alice.click("cancel")
alice.wait_until("return !document.querySelector('.crop-frame')", "kept the crop sheet up")
alice.portrait_must_be(256, 256, "lime", "lime", "lime")

# And: drags half way to the next stripe, zooms in, and then drags past the
# end of the picture
alice.pick_photo("red", "lime", "blue")
alice.drag_photo(0.5)
alice.use_photo()
alice.portrait_must_be(256, 256, "red", alice.portrait()[3], "lime")
alice.pick_photo("red", "lime", "blue")
alice.js(
    "const zoom = document.querySelector('.crop-zoom input');"
    "zoom.value = zoom.max; zoom.dispatchEvent(new Event('input', {bubbles: true}));"
)
for _ in range(16):
    alice.drag_photo(0.8)
alice.use_photo()
alice.portrait_must_be(38, 38, "red", "red", "red")
alice.click("save")

# Then: her page has all three, and her relays are as they were
alice.wait_for("alicia")
alice.wait_for("tablet")
alice.wait_until("return !!document.querySelector('img.portrait')", "lost her new photo")
alice.portrait_must_be(38, 38, "red", "red", "red")
alice.open_settings()
alice.wait_for(RELAY_NAME)
alice.wait_for(CLOSED_RELAY_NAME)
print("ok: one edit button, for a contact and for herself")

# When: bob starts the app again and opens her page, which asks her device
bob.reload()
bob.wait_for("+ new chat")
bob.click("People")
bob.wait_for("+ add contact")
bob.open_person("alice")

# Then: it says what she calls herself now, under the name he has for her
bob.wait_for("calls themself “alicia”")
if bob.js("return document.querySelector('.profile h2').innerText") != "alice":
    bob.fail("took her new name for his own name for her")
print("ok: a contact's new name, heard from them")

# When: she removes the relay that refuses everyone
link_with_both = alice.invite_link()
alice.open_settings()
alice.click(CLOSED_RELAY_NAME)
alice.wait_for(CLOSED_RELAY)
alice.click("remove this relay")
alice.click("⚠ confirm — remove this relay")

# Then: it is gone at once, from her code too
alice.wait_for("relay removed")
alice.wait_for("your relays")
alice.wait_until(f"return !document.body.innerText.includes({json.dumps(CLOSED_RELAY_NAME)})", "still lists the removed relay")
if len(alice.invite_link()) >= len(link_with_both):
    alice.fail("still hands out the removed relay")

# When: she types it in again, once wrongly
alice.open_settings()
alice.click("add a relay")
alice.wait_for("scan a relay QR")
alice.fill("or paste a relay code", "not a relay")
alice.click("add")
alice.wait_for("❌")
alice.fill("or paste a relay code", "ZINK-RELAY:" + CLOSED_RELAY)
alice.click("add")

# Then: only the real one is kept, next to the one she had
alice.wait_for("relay added")
alice.wait_for("your relays")
alice.wait_for(CLOSED_RELAY_NAME)
alice.wait_for(RELAY_NAME)
if "not a relay" in alice.text():
    alice.fail("kept a relay that is none")
print("ok: a relay removed and added, each saved where it was done")

# When: she looks under the hood
alice.click("diagnostics")

# Then: it says who this device is and where it listens, and can be copied;
# a browser keeps no log to show
alice.wait_for("this device's key")
alice.wait_for(RELAY)
alice.js("navigator.clipboard.writeText = async text => { window.copied = text; }; window.copied = ''")
alice.click("copy all of this")
alice.wait_until("return window.copied !== ''", "copied nothing")
report = alice.js("return window.copied")
if not report.startswith("zink 0.") or RELAY not in report or short_key_of(alice_code) not in report:
    alice.fail(f"copied {report!r}")
if alice.js("return !!document.querySelector('.log')"):
    alice.fail("shows a log a browser does not keep")
print("ok: the diagnostics page")

# Given: a second device of alice's, whose camera sees a relay's code
relay_on_camera = os.path.join(WORK, "relay.y4m")
film_relay_code(os.path.join(WORK, "closed.log"), relay_on_camera)
second = Browser("alice's laptop", camera_shows=relay_on_camera)
second.set_up("alice laptop", relays=[RELAY], with_photo=True)

# Then: the photo cropped during setup is hers
second.click("Me")
second.wait_for("show my code")
second.wait_until("return !!document.querySelector('img.portrait')", "has no photo from setup")
second.portrait_must_be(256, 256, "red", "red", "red")
print("ok: a photo cropped during setup")

# When: she scans it, first where a device's code is wanted
second.click("devices")
second.click("link a device")
second.click("scan its QR")
second.wait_for("that's a relay's code")
second.camera_must_be_off()
second.open_settings()
second.click("add a relay")
second.click("scan a relay QR")

# Then: the relay is hers
second.wait_for("relay added")
second.wait_for("your relays")
second.wait_for(f":{CLOSED_RELAY_NAME.split(':')[1]}")
second.camera_must_be_off()
print("ok: a relay added by scanning the code it prints")

# Given: that device's code
second_code = second.my_code()

# When: she links it from its code
alice.click("Me")
alice.wait_for("show my code")
alice.click("devices")
alice.wait_for("none linked yet")
alice.click("link a device")
alice.fill("or paste its code", second_code)
alice.click("link from pasted code")

# Then: nothing is linked before she has compared fingerprints
alice.wait_for("is “alice laptop” your device?")
second.click("Me")
second.wait_for("show my code")
second.click("devices")
second.wait_for("this device")
fingerprint = second.js("return document.querySelector('#record-text').innerText")
if fingerprint not in alice.text():
    alice.fail("does not show the fingerprint the other device shows")
alice.click("yes, this is my device")
alice.wait_for("linked")
alice.wait_for("your other devices")
alice.wait_for("alice laptop")

# When: she unlinks it again
alice.click("alice laptop")
alice.wait_for("not yours any more?")
alice.click("unlink")

# Then: she has one device
alice.wait_for("none linked yet")
print("ok: a device linked by its code, and unlinked")

# When: the second device links alice's in turn, and calls it compromised
alices_code = alice.my_code()
second.click("Me")
second.wait_for("show my code")
second.click("devices")
second.click("link a device")
second.fill("or paste its code", alices_code)
second.click("link from pasted code")
second.wait_for("is “alicia” your device?")
second.click("yes, this is my device")
second.wait_for("your other devices")
second.click("alicia")
second.wait_for("not yours any more?")
second.click("mark compromised")
second.click("⚠ confirm — mark compromised")

# Then: it is no device of hers
second.wait_for("marked compromised")
second.wait_for("none linked yet")

# When: she removes every relay
second.open_settings()
for port in (CLOSED_RELAY_NAME.split(":")[1], RELAY_NAME.split(":")[1]):
    row = "[...document.querySelectorAll('.link-row')].find(e => e.innerText.includes(arguments[0]))"
    second.js(f"{row}.click()", ":" + port)
    second.wait_for("remove this relay")
    second.click("remove this relay")
    second.click("⚠ confirm — remove this relay")
    second.wait_for("your relays")

# Then: her page says what that means, and there is no code to show
second.click("Me")
second.wait_for("no relay yet")
second.click("show my code")
second.wait_for("no relay yet")
if "❌" in second.text() or "copy code" in second.text():
    second.fail("offers a code nobody could write to")
second.quit()
print("ok: a device called compromised, and the last relay removed")

# When: alice ticks what friends may hear about robert, and unticks one
TICKED = "return [...document.querySelectorAll('.tick')].map(t => t.innerText.trim() + ':' + t.firstElementChild.checked)"
alice.click("People")
alice.wait_for("+ add contact")
alice.open_person("robert")
alice.click("shared with friends")
alice.wait_for("what you share")
alice.js("document.querySelectorAll('.tick input')[0].click()")
alice.wait_for("sharing the name")
alice.js("document.querySelectorAll('.tick input')[1].click()")
alice.wait_for("sharing the photo")
alice.js("document.querySelectorAll('.tick input')[1].click()")
alice.wait_for("no longer sharing it")

# Then: the page says the same when it is opened again
alice.back()
alice.wait_for("conversations")
alice.click("shared with friends")
alice.wait_for("what you share")
ticked = alice.js(TICKED)
if ticked != ["the name “robert”:true", "your photo of them:false"]:
    alice.fail(f"remembers {ticked!r} as shared")

# When: she opens their conversation from his page
alice.back()
alice.wait_for("conversations")
alice.click("conversations")
alice.wait_for("look at this one")
alice.resize(400)
alice.js("document.querySelector('.row').click()")

# Then: it is at its latest message, in a window too low to hold them all,
# with the message box in sight
alice.wait_for("hello bob, from a browser")
alice.wait_until(
    "const list = document.querySelector('.messages');"
    "const last = [...list.querySelectorAll('.msg')].at(-1).getBoundingClientRect();"
    "const box = document.querySelector('.composer-row').getBoundingClientRect();"
    "return list.scrollTop > 0 && last.bottom <= box.top && box.bottom <= innerHeight;",
    "does not open a long chat at its end",
)
alice.resize(860)

# Then: back from it is Chats, wherever it was opened
alice.back()
alice.wait_for("+ new chat")
print("ok: a contact's page, and the pages under it")

# Given: the app's service worker, holding a copy of every file in the bundle
SHELL = "(await caches.keys()).filter(name => name.startsWith('zink-shell-'))"
alice.wait_until_awaited(
    "!!(await navigator.serviceWorker.getRegistration())?.active", "has no service worker"
)
held = alice.awaited(f"(await (await caches.open({SHELL}[0])).keys()).length")
bundled = sum(len(files) for _, _, files in os.walk(APP_DIR)) - 1  # all but sw.js
if held != bundled:
    alice.fail(f"holds {held} of the bundle's {bundled} files")

# When: the page asks for a notification, as the app does on a new message
alice.allow_notifications()
boot = glob.glob(os.path.join(APP_DIR, "pkg/snippets/*/src/web/boot.js"))[0]
boot = os.path.relpath(boot, APP_DIR)
shown = alice.awaited(
    f"(await (await import('./{boot}')).notify('bob', 'a new message', 'ab12'),"
    " (await (await navigator.serviceWorker.getRegistration()).getNotifications())"
    ".map(n => n.title + ': ' + n.body))"
)

# Then: the service worker shows it
if shown != ["bob: a new message"]:
    alice.fail(f"showed {shown!r} for a notification")
print("ok: the service worker holds the app and shows its notifications")

# When: a new version is deployed, and alice launches twice
deploy = {"index.html": ("<title>zink</title>", "<title>zink, redeployed</title>")}
with open(os.path.join(APP_DIR, "sw.js")) as worker:
    version = worker.read().split('VERSION = "')[1].split('"')[0]
deploy["sw.js"] = (version, "redeployed")
for name, (old, new) in deploy.items():
    path = os.path.join(APP_DIR, name)
    with open(path) as file:
        text = file.read()
    with open(path, "w") as file:
        file.write(text.replace(old, new))
alice.click("Me")
alice.wait_for("show my code")
alice.reload()
alice.wait_for("+ new chat")
# (Reloaded on Me: it starts on Chats, at the first entry of its history.)
alice.wait_until("return history.state === '0'", "kept its place in history over a reload")
first_launch = alice.js("return document.title")
alice.wait_until_awaited(
    "!!(await navigator.serviceWorker.getRegistration())?.waiting",
    "never downloaded the new version",
)
alice.reload()
alice.wait_for("+ new chat")

# Then: the first runs the version she had, the second the new one, alone
if first_launch != "zink":
    alice.fail(f"switched versions mid-download (title {first_launch!r})")
alice.wait_until("return document.title === 'zink, redeployed'", "still runs the old version")
if alice.awaited(SHELL) != ["zink-shell-redeployed"]:
    alice.fail(f"kept old copies of the app: {alice.awaited(SHELL)!r}")
print("ok: a new deploy took over on the launch after it downloaded")

# When: the app's host goes away, and alice launches again
with open(os.path.join(WORK, "app-host.pid")) as pid:
    os.kill(int(pid.read()), signal.SIGTERM)
time.sleep(0.5)
alice.reload()

# Then: the app starts from its own copy, with her chat in it
alice.wait_for("+ new chat")
alice.wait_for("look at this one")
print("ok: the app started with its host gone")

# And: a second tab on the same profile refuses to run
alice.open_second_tab()
alice.wait_for("zink is open elsewhere", seconds=10)
print("ok: the second tab stood down")

alice.quit()
bob.quit()
