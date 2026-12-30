/// <reference types="node" />
import { spawn, type ChildProcess } from "node:child_process"
import { existsSync } from "node:fs"
import { mkdtemp, rm } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { once } from "node:events"
import { afterAll, beforeAll, describe, expect, test } from "vitest"
import { createServer, type ViteDevServer } from "vite"

const chrome = [
  process.env.CHROME_BIN,
  "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
  "/usr/bin/google-chrome",
  "/usr/bin/chromium",
].find(path => path && existsSync(path))

function installBackend() {
  const callbacks: Record<number, (event: unknown) => void> = {}
  const listeners: Record<string, number> = {}
  const writes: [string, unknown][] = []
  const attempts: string[] = []
  let enabled = true
  let paused = false
  let queued = true
  let excluded = false
  let dismissed = false
  let selectedDevice = "pilot"
  let device = "pilot"
  let lastDecision: { kind: string; target: string; key: null; batch: string | null } | null = null
  const card = () => ({
    key: "review|a_plan|rev1|2027-01-01",
    trigger: "review",
    target: "a_plan",
    evidence_revision: "rev1",
    occurrence: "2027-01-01",
    kind: "review",
    prompt: "Has compliance cleared the Harbor voucher restart?",
    uncertain: true,
    sources: [{ id: "f_harbor", note: "n_harbor" }],
    project: "project/harbor",
    local_date: "2027-01-01",
    question_id: "q_harbor",
  })
  function status() {
    return {
      enabled: enabled && selectedDevice === device,
      paused,
      device,
      selected_device: selectedDevice,
      epoch: 1,
      quiet_start: 1320,
      quiet_end: 480,
      timezone: "UTC",
      projects: ["project/harbor"],
      pending: queued && enabled && !paused && !excluded && !dismissed ? 1 : 0,
      shown_today: dismissed || excluded ? 0 : 1,
      last_decision: lastDecision,
    }
  }
  function currentCard() {
    if (!enabled || paused || excluded || dismissed || selectedDevice !== device) return null
    return card()
  }
  Object.assign(window, {
    __discoveryTest: {
      writes, attempts,
      disable: () => { enabled = false; queued = false },
      queue: () => { queued = true; enabled = true; dismissed = false; excluded = false },
      otherDevice: () => { device = "other" },
      pilotDevice: () => { device = "pilot"; selectedDevice = "pilot" },
    },
    __TAURI_EVENT_PLUGIN_INTERNALS__: { unregisterListener() {} },
    __TAURI_INTERNALS__: {
      metadata: { currentWindow: { label: "main" } },
      transformCallback(callback: (event: unknown) => void) {
        const id = Object.keys(callbacks).length + 1
        callbacks[id] = callback
        return id
      },
      async invoke(command: string, args: Record<string, string> = {}) {
        if (command.startsWith("discoveries_") && command !== "discoveries_status" && command !== "discoveries_card") {
          attempts.push(command)
        }
        switch (command) {
          case "plugin:event|listen":
            listeners[args.event] = Number(args.handler)
            return Number(args.handler)
          case "config_get": return { kb_path: "/tmp/test-kb" }
          case "kb_open": return { root: "/tmp/test-kb", device }
          case "hotkey_status": return { issue: null }
          case "status":
            return { queue_len: 0, failed_count: 0, open_questions: 0, connector: "ready",
              connector_name: "Test", worker_running: true, worker_error: null }
          case "questions_list": return []
          case "summaries_list": return []
          case "memory_list":
            return { entries: [], entities: { people: [], projects: [{ id: "project/harbor", name: "Harbor", kind: "project" }], items: [] }, undoable: [], writable: true }
          case "library_ledger": return []
          case "library_entities": return { people: [], projects: [{ id: "project/harbor", name: "Harbor", kind: "project" }], items: [] }
          case "library_note_facts": return []
          case "discoveries_status": return status()
          case "discoveries_card": return currentCard()
          case "discoveries_enable":
            enabled = true; selectedDevice = device; writes.push([command, args]); return status()
          case "discoveries_disable":
            enabled = false; queued = false; writes.push([command, args]); return status()
          case "discoveries_pause":
            paused = true; writes.push([command, args]); return status()
          case "discoveries_resume":
            paused = false; writes.push([command, args]); return status()
          case "discoveries_dismiss":
            dismissed = true; queued = false
            lastDecision = { kind: "dismiss", target: "a_plan", key: null, batch: null }
            writes.push([command, args]); return lastDecision
          case "discoveries_snooze":
            queued = false
            lastDecision = { kind: "snooze", target: "a_plan", key: null, batch: null }
            writes.push([command, args]); return lastDecision
          case "discoveries_stop":
            dismissed = true
            lastDecision = { kind: "stop", target: "a_plan", key: null, batch: null }
            writes.push([command, args]); return lastDecision
          case "discoveries_exclude":
            excluded = true; queued = false
            lastDecision = { kind: "exclude", target: "q_harbor", key: null, batch: "b_ex" }
            writes.push([command, args]); return lastDecision
          case "discoveries_undo":
            dismissed = false; excluded = false; queued = true; lastDecision = null
            writes.push([command, args]); return { kind: "dismiss", target: "a_plan", key: null, batch: null }
          case "discoveries_open_source":
            writes.push([command, args]); return "n_harbor"
          case "discoveries_set_quiet":
          case "discoveries_select_projects":
            writes.push([command, args]); return status()
          default: throw Error(`Unexpected Tauri command ${command}`)
        }
      },
    },
  })
}

describe.skipIf(!chrome)("in-app discovery cards", () => {
  let browser: ChildProcess
  let profile: string
  let server: ViteDevServer
  let socket: WebSocket
  let sequence = 0
  const pending = new Map<number, (result: any) => void>()
  async function send(method: string, params = {}) {
    const id = ++sequence
    const response = new Promise<any>(resolve => pending.set(id, resolve))
    socket.send(JSON.stringify({ id, method, params }))
    const reply = await response
    if (reply.error) throw Error(reply.error.message)
    return reply.result
  }
  async function evaluate(expression: string) {
    const result = await send("Runtime.evaluate", { expression, returnByValue: true })
    if (result.exceptionDetails) throw Error(result.exceptionDetails.exception?.description ?? expression)
    return result.result.value
  }
  async function waitFor(expression: string) {
    try {
      await expect.poll(() => evaluate(expression), { timeout: 5000, message: `Waiting for ${expression}` }).toBeTruthy()
    } catch (error) {
      throw Error(`${String(error)}\n${await evaluate("document.body.innerText")}`)
    }
  }
  async function key(key: string, code = key) {
    const virtual = ({ Tab: 9, Enter: 13, Escape: 27, " ": 32 } as Record<string, number>)[key]
    const event = { key, code, windowsVirtualKeyCode: virtual }
    const text = key === "Enter" ? "\r" : key === " " ? " " : undefined
    await send("Input.dispatchKeyEvent", { ...event, type: text ? "keyDown" : "rawKeyDown", text })
    await send("Input.dispatchKeyEvent", { ...event, type: "keyUp" })
  }

  beforeAll(async () => {
    profile = await mkdtemp(join(tmpdir(), "pith-discovery-"))
    server = await createServer({ server: { host: "127.0.0.1", port: 0, hmr: false } })
    await server.listen()
    browser = spawn(chrome!, [
      "--headless", "--no-first-run", "--disable-background-networking", "--no-default-browser-check",
      "--remote-debugging-port=0", `--user-data-dir=${profile}`, "about:blank",
    ], { stdio: ["ignore", "ignore", "pipe"] })
    const origin = await new Promise<string>((resolve, reject) => {
      browser.once("error", reject)
      browser.once("exit", code => reject(Error(`Chrome exited: ${code}`)))
      let output = ""
      browser.stderr?.on("data", chunk => {
        output += chunk
        const match = output.match(/DevTools listening on ws:\/\/([^/]+)/)
        if (match) resolve(`http://${match[1]}`)
      })
    })
    const [page] = await (await fetch(`${origin}/json/list`)).json()
    socket = new WebSocket(page.webSocketDebuggerUrl)
    await once(socket, "open")
    socket.addEventListener("message", event => {
      const reply = JSON.parse(event.data)
      pending.get(reply.id)?.(reply)
      pending.delete(reply.id)
    })
    await send("Page.enable")
    await send("Page.addScriptToEvaluateOnNewDocument", { source: `(${installBackend.toString()})()` })
    await send("Emulation.setDeviceMetricsOverride", { width: 320, height: 640, deviceScaleFactor: 1, mobile: false })
    await send("Page.navigate", { url: server.resolvedUrls!.local[0] })
  }, 30_000)

  afterAll(async () => {
    socket?.close()
    if (browser?.pid && browser.exitCode === null) {
      const exited = once(browser, "exit")
      browser.kill()
      await exited
    }
    await server?.close()
    if (profile) await rm(profile, { recursive: true, force: true, maxRetries: 3 })
  })

  test("keyboard access, source navigation, and uncertain plan label", async () => {
    await waitFor(`!!document.querySelector('a[href="#memory"]')`)
    await evaluate(`document.querySelector('a[href="#memory"]').focus()`)
    await key("Enter")
    await waitFor(`document.querySelector('.discovery-card')`)
    const text = await evaluate(`document.querySelector('.discoveries').innerText`)
    expect(text).toContain("Has compliance cleared the Harbor voucher restart?")
    expect(text).toContain("Uncertain plan")
    expect(text).toContain("Triggered by current evidence")
    expect(text).toContain("Dismiss hides this occurrence only")
    expect(text).not.toContain("we will continue to run it again")
    await evaluate(`Array.from(document.querySelectorAll('.discovery-card button')).find(b => b.textContent.trim() === 'Open evidence').focus()`)
    await key("Enter")
    await waitFor(`location.hash === '#library?note=n_harbor'`)
    await evaluate(`location.hash = '#memory'`)
    await waitFor(`document.querySelector('.discovery-card')`)
    await evaluate(`Array.from(document.querySelectorAll('.discovery-card button')).find(b => b.textContent.trim() === 'Dismiss this occurrence').focus()`)
    await key("Enter")
    await waitFor(`!document.querySelector('.discovery-card')`)
    expect(await evaluate(`window.__discoveryTest.writes.some(([command]) => command === 'discoveries_dismiss')`)).toBe(true)
  }, 20_000)

  test("disable while queued hides the card", async () => {
    await evaluate(`window.__discoveryTest.queue(); location.hash = '#ask'`)
    await waitFor(`!!document.querySelector('a[href="#ask"][aria-current="page"]')`)
    await evaluate(`location.hash = '#memory'`)
    await waitFor(`document.querySelector('.discovery-card')`)
    await evaluate(`window.__discoveryTest.disable(); location.hash = '#ask'`)
    await evaluate(`location.hash = '#memory'`)
    await waitFor(`document.querySelector('.discoveries')?.innerText.includes('Discoveries stay off')`)
    expect(await evaluate(`document.querySelector('.discovery-card')`)).toBeNull()
  }, 15_000)

  test("rapid double action writes once", async () => {
    await evaluate(`window.__discoveryTest.queue(); location.hash = '#ask'`)
    await evaluate(`location.hash = '#memory'`)
    await waitFor(`document.querySelector('.discovery-card')`)
    const before = await evaluate(`window.__discoveryTest.attempts.filter(command => command === 'discoveries_dismiss').length`)
    await evaluate(`(() => {
      const button = Array.from(document.querySelectorAll('.discovery-card button')).find(b => b.textContent.trim() === 'Dismiss this occurrence')
      button.click(); button.click()
    })()`)
    await waitFor(`!document.querySelector('.discovery-card')`)
    const after = await evaluate(`window.__discoveryTest.attempts.filter(command => command === 'discoveries_dismiss').length`)
    expect(after - before).toBe(1)
  }, 15_000)

  test("exclusion leaves zero cards", async () => {
    await evaluate(`window.__discoveryTest.queue(); location.hash = '#ask'`)
    await evaluate(`location.hash = '#memory'`)
    await waitFor(`document.querySelector('.discovery-card')`)
    await evaluate(`Array.from(document.querySelectorAll('.discovery-card button')).find(b => b.textContent.trim() === 'Confirm exclusion').click()`)
    await waitFor(`!document.querySelector('.discovery-card')`)
    expect(await evaluate(`document.querySelectorAll('.discovery-card').length`)).toBe(0)
  }, 15_000)

  test("only the selected pilot device is enabled", async () => {
    await evaluate(`window.__discoveryTest.queue(); window.__discoveryTest.otherDevice(); location.hash = '#ask'`)
    await evaluate(`location.hash = '#memory'`)
    await waitFor(`document.querySelector('.discoveries')`)
    expect(await evaluate(`document.querySelector('.discovery-card')`)).toBeNull()
    await evaluate(`window.__discoveryTest.pilotDevice(); location.hash = '#ask'`)
    await evaluate(`location.hash = '#memory'`)
    await waitFor(`document.querySelector('.discovery-card')`)
  }, 15_000)
})
