"""The web shell, end to end: two browsers (separate profiles, so separate
keys and stores) set up a profile on one relay, add each other, and exchange
a message each way without a reload. Then one opens a second tab, which must
refuse to run. Driven over WebDriver; run by web/e2e/run.sh.

usage: chat.py <chromedriver-url> <app-url> <relay-spec>
"""

import json
import sys
import time
import urllib.error
import urllib.request

DRIVER, APP, RELAY = sys.argv[1:4]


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

    def __init__(self, name):
        self.name = name
        chrome = {"args": ["--headless=new", "--disable-gpu", "--window-size=420,860"]}
        capabilities = {"alwaysMatch": {"goog:chromeOptions": chrome}}
        self.session = webdriver("POST", "/session", {"capabilities": capabilities})["sessionId"]
        webdriver("POST", f"/session/{self.session}/url", {"url": APP})

    def js(self, script, *args):
        body = {"script": script, "args": list(args)}
        return webdriver("POST", f"/session/{self.session}/execute/sync", body)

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

    def set_up(self, name):
        """First run: name, relay, done. Returns this device's `ZINK:` code."""
        self.wait_for("continue")
        self.fill("your name", name)
        self.click("continue")
        self.wait_for("your relay")
        self.fill("paste a relay code", RELAY)
        self.click("add relay")
        self.click("finish setup")
        self.wait_for("+ new chat")
        self.click("Me")
        self.wait_for("ZINK:")
        return self.js(
            "return [...document.querySelectorAll('#record-text')]"
            ".map(e => e.innerText).find(t => t.startsWith('ZINK:'))"
        )

    def add_contact(self, code, name):
        self.click("People")
        self.wait_for("+ add contact")
        self.click("+ add contact")
        self.fill("paste their code", code)
        self.click("add from pasted text")
        self.wait_for("added " + name)

    def open_second_tab(self):
        self.js("window.open(location.href, '_blank'); return true")
        time.sleep(2)
        handles = webdriver("GET", f"/session/{self.session}/window/handles")
        webdriver("POST", f"/session/{self.session}/window", {"handle": handles[-1]})

    def quit(self):
        webdriver("DELETE", f"/session/{self.session}")


# Given: two people, each set up on the relay, each holding the other's code
alice, bob = Browser("alice"), Browser("bob")
alice_code = alice.set_up("alice")
bob_code = bob.set_up("bob")
alice.add_contact(bob_code, "bob")
bob.add_contact(alice_code, "alice")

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
