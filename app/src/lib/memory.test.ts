/// <reference types="node" />
import { spawn, type ChildProcess } from "node:child_process"
import { existsSync } from "node:fs"
import { mkdtemp, rm } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { once } from "node:events"
import { afterAll, beforeAll, describe, expect, test } from "vitest"
import { createServer, type ViteDevServer } from "vite"
import { identityChanges, partition } from "./memory"
import type { IdentityImpact } from "./commands"
test("explicit subset", () => {
  expect(partition(["ui","sort"], ["ui"])).toEqual({confirm:["ui"], reject:["sort"]})
})
test("merge preview lists aliases removed", () => {
  const impact = {
    from: "person/lan-tran", into: "person/lan-nguyen", revision: "r1",
    from_name: "Lan Tran", into_name: "Lan Nguyen",
    compatible: true, reversible: true, cycle_risk: false,
    aliases_added: ["Lan Tran"], aliases_removed: ["Lan"],
    affected_facts: [], affected_relationships: [],
    status_before: null, status_after: null,
    project_before: null, project_after: null,
    due_before: null, due_after: null, warnings: [],
  } as IdentityImpact
  expect(identityChanges(impact).some(line => line.includes("Aliases removed") && line.includes("Lan"))).toBe(true)
})

// Exercise the real compiled route, keyboard events and layout. Only the Tauri
// transport is substituted; the Rust suites test the corresponding disk writes.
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
  const filters: Record<string, string>[] = []
  let version = 0
  let open = true
  function counts() {
    return { queue_len: 0, failed_count: 0, open_questions: Number(open), connector: "ready",
      connector_name: "Test", worker_running: true, worker_error: null }
  }
  function emit() { callbacks[listeners.status]?.({ payload: counts() }) }
  const source = { note: "n_1", quote: "Voucher UI and Voucher sorting may be part of the feature.", fact: "f_1" }
  const historicalSource = { note: "n_0", quote: "Voucher UI was previously linked to the feature.", fact: "f_0", historical: true }
  const link = () => ({
    parent: "item/feature", project: "project/harbor", revision: `${version}`, candidate_ids: ["a_ui", "a_sort"],
    candidates: [["a_ui", "Voucher UI"], ["a_sort", "Voucher sorting"]].map(([assertion, child_name]) => ({
      assertion, child: `item/${assertion}`, child_name, parent: "item/feature", parent_name: "Harbor voucher feature",
      explicit: false, facts: ["f_1"], excerpts: [source, historicalSource],
    })),
  })
  const question = () => ({
    id: "q", kind: "model_unsure", entity: null, name: null, facts: ["f_1"],
    prompt: "Are the Voucher UI and Voucher sorting tasks part of Harbor voucher feature?", link: link(),
    options: [{ label: "Yes, both", picked: ["a_ui", "a_sort"] }, { label: "Neither", picked: [] }],
  })
  const entry = {
    key: "assertion:a_ui", assertion: "a_ui", batch: "b_seed", kind: "hierarchy", belief: "Voucher UI is part of Harbor voucher feature",
    reason: null, project: "project/harbor", confirmed: false, active: true, origin: "inference",
    basis: "proposal", excerpts: [source], at: "2026-12-01T10:00:00+07:00", affected: ["item/a_ui"], offer_exclusion: true,
  }
  const inferred = {
    ...entry, key: "entity:item/feature", kind: "entity", assertion: null, batch: null,
    belief: "Inferred item Harbor voucher feature", affected: ["item/feature"], offer_exclusion: false,
  }
  const supersession = {
    ...entry, key: "assertion:a_super", assertion: "a_super", kind: "supersession",
    belief: "Later claim supersedes earlier claim", confirmed: true, origin: "owner",
    basis: "owner", affected: ["a_old", "a_new"], offer_exclusion: false,
  }
  let showInferred = false
  let showSupersession = false
  let showSummaries = false
  let remembered = true
  const entities = {
    people: [], items: [{ id: "item/a_ui", name: "Voucher UI", kind: "item" }],
    projects: [
      { id: "project/harbor", name: "Harbor", kind: "project" },
      { id: "project/meadow", name: "Meadow", kind: "project" },
    ],
  }
  Object.assign(window, {
    __memoryTest: { writes, attempts, filters, stale: () => { version++ }, infer: () => { showInferred = true }, supersede: () => { showSupersession = true }, summaries: () => { showSummaries = true } },
    __TAURI_EVENT_PLUGIN_INTERNALS__: { unregisterListener() {} },
    __TAURI_INTERNALS__: {
      metadata: { currentWindow: { label: "main" } },
      transformCallback(callback: (event: unknown) => void) {
        const id = Object.keys(callbacks).length + 1
        callbacks[id] = callback
        return id
      },
      async invoke(command: string, args: Record<string, string> = {}) {
        if (["questions_link_save", "questions_answer", "memory_decide", "undo_batch"].includes(command)) attempts.push(command)
        switch (command) {
          case "plugin:event|listen":
            listeners[args.event] = Number(args.handler)
            return Number(args.handler)
          case "config_get": return { kb_path: "/tmp/test-kb" }
          case "kb_open": return { root: "/tmp/test-kb", device: "test" }
          case "hotkey_status": return { issue: null }
          case "status": return counts()
          case "questions_list": return open ? [question()] : []
          case "questions_link_preview": return link()
          case "questions_link_save":
            if (args.revision !== `${version}`) throw "Refresh required: the question changed."
            writes.push([command, args])
            open = false
            version++
            emit()
            return { batch: "b_save" }
          case "summaries_list":
          case "summaries_regenerate":
            return showSummaries ? [{
              id: "summary:project/harbor:2026-12-01:2026-12-31",
              scope: "project/harbor",
              project: "project/harbor",
              window: ["2026-12-01", "2026-12-31"],
              updated_at: "2026-12-22T10:00:00+07:00",
              uncertainty: true,
              sentences: [{
                role: "observed",
                text: "Harbor voucher feature is blocked as of 2026-12-22.",
                cites: ["f_1"],
                notes: ["n_1"],
                uncertain: false,
              }, {
                role: "inferred",
                text: "Unconfirmed blocked remains open.",
                cites: ["f_1"],
                notes: ["n_1"],
                uncertain: true,
              }],
            }, {
              id: "summary:item/meadow-voucher-ui:2026-12-01:2026-12-31",
              scope: "item/meadow-voucher-ui",
              project: "project/meadow",
              window: ["2026-12-01", "2026-12-31"],
              updated_at: "2026-12-12T10:00:00+07:00",
              uncertainty: false,
              sentences: [{
                role: "observed",
                text: "Voucher UI is done as of 2026-12-12.",
                cites: ["f_history_002"],
                notes: ["n_meadow"],
                uncertain: false,
              }],
            }] : []
          case "memory_list": {
            const filter = args.filter as unknown as { project?: string; kind?: string; search?: string; confirmed?: boolean }
            filters.push(args.filter as unknown as Record<string, string>)
            const entries = [...(remembered ? [entry] : []), ...(showInferred ? [inferred] : []), ...(showSupersession ? [supersession] : [])].filter(row =>
              (!filter.project || filter.project === row.project) && (!filter.kind || filter.kind === row.kind)
              && (filter.confirmed === undefined || filter.confirmed === row.confirmed)
              && (!filter.search || row.belief.toLowerCase().includes(filter.search.toLowerCase())))
            return { entries, entities, undoable: [], writable: true }
          }
          case "memory_preview": {
            const ids = (args.candidateIds ?? args.candidate_ids ?? []) as unknown as string[]
            if (ids.includes("a_super")) {
              return { revision: `${version}`, candidate_ids: ["a_super"], candidates: [supersession], offer_exclusion: false,
                body: { kind: "supersedes", from: "a_old", to: "a_new" } }
            }
            return { revision: `${version}`, candidate_ids: ["a_ui"], candidates: [entry], offer_exclusion: true,
              body: { kind: "part_of", from: "item/a_ui", to: "item/feature" } }
          }
          case "memory_registry_preview":
            return { revision: `${version}`, entry: inferred, actions: ["confirm", "reject"] }
          case "memory_decide": {
            writes.push([command, args.write])
            const write = args.write as unknown as { action: string }
            if (write.action === "registry") showInferred = false
            else remembered = false
            version++
            emit()
            return { batch: "b_memory" }
          }
          case "batches_list":
            return [{ batch: "b_save", at: entry.at, facts: ["Confirm Voucher UI; reject Voucher sorting"],
              notes: [], undone: open, can_undo: !open }]
          case "failed_notes": return []
          case "undo_batch":
            writes.push([command, args])
            open = true
            version++
            emit()
            return { batch: "b_undo" }
          case "discoveries_status":
            return { enabled: false, paused: false, device: "test", selected_device: null, epoch: 0,
              quiet_start: 1320, quiet_end: 480, timezone: "UTC", projects: [], pending: 0, shown_today: 0, last_decision: null }
          case "discoveries_card":
            return null
          default: throw Error(`Unexpected Tauri command ${command}`)
        }
      },
    },
  })
}

describe.skipIf(!chrome)("owner workflow in Chromium", () => {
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
      throw Error(`${String(error)}\n${await evaluate(`JSON.stringify({
        text: document.querySelector('.owner-review')?.previousElementSibling?.innerText ?? document.body.innerText,
        active: document.activeElement?.outerHTML.slice(0, 120),
        dialog: document.querySelector('dialog[open]')?.innerText
      })`)}`)
    }
  }
  async function key(key: string, code = key) {
    const virtual = ({ Tab: 9, Enter: 13, Escape: 27, " ": 32 })[key]
    const event = { key, code, windowsVirtualKeyCode: virtual }
    const text = key === "Enter" ? "\r" : key === " " ? " " : undefined
    await send("Input.dispatchKeyEvent", { ...event, type: text ? "keyDown" : "rawKeyDown", text })
    await send("Input.dispatchKeyEvent", { ...event, type: "keyUp" })
  }

  beforeAll(async () => {
    profile = await mkdtemp(join(tmpdir(), "pith-browser-"))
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

  test("keyboard subset, 320px layout, cancel, stale Save, and Changes undo", async () => {
    await waitFor(`!!document.querySelector('a[href="#questions"]')`)
    await evaluate(`document.querySelector('a[href="#questions"]').focus()`)
    await key("Enter")
    await waitFor(`document.querySelectorAll('fieldset input[type=checkbox]').length === 2`)
    expect(await evaluate(`document.body.innerText`)).toMatch(/Historical:.*Voucher UI was previously linked to the feature/)
    expect(await evaluate(`document.body.innerText`)).toMatch(/Voucher UI and Voucher sorting may be part of the feature/)
    await evaluate(`document.querySelector('a[href="#settings"]').focus()`)
    await key("Tab")
    expect(await evaluate(`document.activeElement.type`)).toBe("checkbox")
    await key(" ", "Space")
    expect(await evaluate(`Array.from(document.querySelectorAll('fieldset input')).map(input => input.checked)`)).toEqual([true, false])
    await key("Tab")
    await key("Tab")
    expect(await evaluate(`document.activeElement.textContent.trim()`)).toBe("Preview selection")
    await key("Enter")
    await waitFor(`document.querySelector('dialog[open]')`)
    const preview = `document.querySelector('dialog[open]').innerText`
    expect(await evaluate(preview)).toMatch(/Confirm: Voucher UI.*\nReject: Voucher sorting/)
    expect(await evaluate(`document.documentElement.scrollWidth <= document.documentElement.clientWidth
      && document.querySelector('dialog[open]').scrollWidth === document.querySelector('dialog[open]').clientWidth`)).toBe(true)
    await key("Escape")
    await waitFor(`!document.querySelector('dialog[open]') && document.activeElement.textContent.trim() === 'Preview selection'`)
    expect(await evaluate(`window.__memoryTest.writes`)).toEqual([])
    expect(await evaluate(`window.__memoryTest.attempts`)).toEqual([])

    await key("Enter")
    await waitFor(`document.querySelector('dialog[open]')`)
    await evaluate(`window.__memoryTest.stale()`)
    await key("Tab")
    await key("Tab")
    await key("Enter")
    await waitFor(`${preview}.includes('Refresh required')`)
    expect(await evaluate(`window.__memoryTest.writes`)).toEqual([])
    expect(await evaluate(`window.__memoryTest.attempts`)).toEqual(["questions_link_save"])
    expect(await evaluate(`document.querySelector('dialog[open] button.btn-primary').disabled`)).toBe(true)
    await key("Escape")

    await evaluate(`Array.from(document.querySelectorAll('button')).find(b => b.textContent.trim() === 'Preview selection').focus()`)
    await key("Enter")
    await waitFor(`document.querySelector('dialog[open]')`)
    await key("Tab")
    await key("Tab")
    await key("Enter")
    await waitFor(`document.body.innerText.includes('Nothing needs you')`)
    expect(await evaluate(`window.__memoryTest.writes[0][1].picked`)).toEqual(["a_ui"])
    expect(await evaluate(`document.querySelector('a[href="#questions"] .chip')`)).toBeNull()

    await evaluate(`location.hash = '#changes'`)
    await waitFor(`Array.from(document.querySelectorAll('button')).some(b => b.textContent.trim() === 'Undo this batch')`)
    await evaluate(`Array.from(document.querySelectorAll('button')).find(b => b.textContent.trim() === 'Undo this batch').focus()`)
    await key("Enter")
    await waitFor(`document.querySelector('dialog[open]')`)
    await key("Tab")
    await key("Tab")
    await key("Enter")
    await waitFor(`document.querySelector('a[href="#questions"] .chip')?.textContent.trim() === '1'`)
    expect(await evaluate(`window.__memoryTest.writes.map(([command]) => command)`)).toEqual(["questions_link_save", "undo_batch"])
    await evaluate(`location.hash = '#questions'`)
    await waitFor(`document.querySelectorAll('fieldset input[type=checkbox]').length === 2`)
  }, 25_000)

  test("Memory route lists source, filters and previews without writing on cancellation", async () => {
    const writeCount = await evaluate(`window.__memoryTest.writes.length`)
    const attemptCount = await evaluate(`window.__memoryTest.attempts.length`)
    await evaluate(`location.hash = '#memory'`)
    await waitFor(`document.querySelector('main.memory article')`)
    expect(await evaluate(`document.querySelector('main.memory article a').hash`)).toBe("#library?note=n_1")
    await evaluate(`(() => {
      const controls = document.querySelectorAll('main.memory :is(select, input)');
      ['project/harbor', 'hierarchy', 'no', 'voucher'].forEach((value, i) => {
        controls[i].value = value;
        controls[i].dispatchEvent(new Event(i === 3 ? 'input' : 'change', { bubbles: true }));
      });
    })()`)
    await waitFor(`window.__memoryTest.filters.at(-1)?.search === 'voucher'`)
    expect(await evaluate(`window.__memoryTest.filters.at(-1)`)).toEqual({
      project: "project/harbor", kind: "hierarchy", confirmed: false, search: "voucher",
    })
    expect(await evaluate(`document.documentElement.scrollWidth <= document.documentElement.clientWidth`)).toBe(true)
    const search = `document.querySelector('main.memory input[type=search]')`
    await evaluate(`${search}.value = 'unmatched'; ${search}.dispatchEvent(new Event('input', { bubbles: true }))`)
    await waitFor(`document.querySelector('main.memory').innerText.includes('No memory entries match')`)
    await evaluate(`${search}.value = 'voucher'; ${search}.dispatchEvent(new Event('input', { bubbles: true }))`)
    await waitFor(`!!document.querySelector('main.memory article')`)
    await evaluate(`Array.from(document.querySelectorAll('main.memory article button')).find(b => b.textContent.trim() === 'Forget').focus()`)
    await key("Enter")
    await waitFor(`document.querySelector('dialog[open]')?.innerText.includes('Source notes and Git history are retained')`)
    await key("Tab")
    await key("Tab")
    await key("Enter")
    await waitFor(`!document.querySelector('dialog[open]')`)
    expect(await evaluate(`window.__memoryTest.writes.length`)).toBe(writeCount)
    expect(await evaluate(`window.__memoryTest.attempts.length`)).toBe(attemptCount)
  }, 15_000)

  test("Forget offers a scoped exclusion; Memory reviews an inferred entity directly", async () => {
    await evaluate(`window.__memoryTest.infer(); location.hash = '#changes'`)
    await waitFor(`!!document.querySelector('a[href="#changes"][aria-current="page"]')`)
    await evaluate(`location.hash = '#memory'`)
    await waitFor(`document.querySelectorAll('main.memory article').length === 2`)
    const show = async (label: string) => {
      await evaluate(`Array.from(document.querySelectorAll('main.memory article button'))
        .find(b => b.textContent.trim() === ${JSON.stringify(label)}).focus()`)
      await key("Enter")
      await waitFor(`document.querySelector('dialog[open] h2')?.textContent.trim() === '${label} memory'`)
    }

    await show("Forget")
    expect(await evaluate(`document.querySelector('dialog[open] input[type=checkbox]').checked`)).toBe(false)
    await key("Tab")
    await key(" ", "Space")
    await key("Tab")
    await key("Tab")
    await key("Enter")
    await waitFor(`document.querySelector('main.memory')?.innerText.includes('Saved: Forget')`)
    expect(await evaluate(`JSON.parse(JSON.stringify(window.__memoryTest.writes.at(-1)[1]))`)).toMatchObject({
      action: "decide", request: { forget: ["a_ui"], exclude: true },
    })

    await show("Reject")
    const attempted = await evaluate(`window.__memoryTest.attempts.length`)
    await key("Escape")
    await waitFor(`!document.querySelector('dialog[open]') && document.activeElement.textContent.trim() === 'Reject'`)
    expect(await evaluate(`window.__memoryTest.attempts.length`)).toBe(attempted)

    await show("Confirm")
    expect(await evaluate(`document.querySelector('dialog[open]').innerText`)).toContain("without merging")
    await key("Tab")
    await key("Tab")
    await key("Enter")
    await waitFor(`document.querySelector('main.memory')?.innerText.includes('Saved: Confirm')`)
    expect(await evaluate(`window.__memoryTest.writes.at(-1)[1]`)).toMatchObject({
      action: "registry", key: "entity:item/feature", decision: "confirm",
    })
  }, 15_000)

  test("Memory offers Edit on supersession assertions and writes nothing on cancellation", async () => {
    const writeCount = await evaluate(`window.__memoryTest.writes.length`)
    await evaluate(`window.__memoryTest.supersede(); location.hash = '#changes'`)
    await waitFor(`!!document.querySelector('a[href="#changes"][aria-current="page"]')`)
    await evaluate(`location.hash = '#memory'`)
    await waitFor(`document.querySelector('main.memory')`)
    await evaluate(`(() => {
      const controls = document.querySelectorAll('main.memory :is(select, input)');
      ['', '', '', ''].forEach((value, i) => {
        controls[i].value = value;
        controls[i].dispatchEvent(new Event(i === 3 ? 'input' : 'change', { bubbles: true }));
      });
    })()`)
    await waitFor(`document.querySelector('main.memory')?.innerText.includes('Later claim supersedes earlier claim')`)
    const supersessionEdit = `Array.from(document.querySelectorAll('main.memory article')).find(article => article.innerText.includes('Later claim supersedes earlier claim'))?.querySelectorAll('button')`
    expect(await evaluate(`Array.from(${supersessionEdit} ?? []).some(b => b.textContent.trim() === 'Edit')`)).toBe(true)
    await evaluate(`Array.from(${supersessionEdit} ?? []).find(b => b.textContent.trim() === 'Edit').focus()`)
    await key("Enter")
    await waitFor(`document.querySelector('dialog[open] h2')?.textContent.trim() === 'Edit memory'`)
    expect(await evaluate(`document.querySelector('dialog[open]').innerText`)).toContain("The new version replaces this belief")
    await key("Escape")
    await waitFor(`!document.querySelector('dialog[open]')`)
    expect(await evaluate(`window.__memoryTest.writes.length`)).toBe(writeCount)
  }, 15_000)

  test("Memory shows summary updated time, uncertainty, source links and regenerate", async () => {
    await evaluate(`window.__memoryTest.summaries(); location.hash = '#changes'`)
    await waitFor(`!!document.querySelector('a[href="#changes"][aria-current="page"]')`)
    await evaluate(`location.hash = '#memory'`)
    await waitFor(`document.querySelector('main.memory')?.innerText.includes('Current summaries')`)
    const text = await evaluate(`document.querySelector('main.memory')?.innerText`)
    expect(text).toContain("Updated:")
    expect(text).toContain("Uncertainty:")
    expect(text).toContain("Source note")
    expect(text).toContain("Regenerate")
    expect(await evaluate(`document.querySelector('main.memory a[href="#library?note=n_1"]')?.hash`)).toBe("#library?note=n_1")
    expect(text).toContain("Voucher UI is done as of 2026-12-12.")
  }, 15_000)

  test("Memory project filter hides Meadow summaries and all-projects still lists both", async () => {
    await evaluate(`window.__memoryTest.summaries(); location.hash = '#changes'`)
    await waitFor(`!!document.querySelector('a[href="#changes"][aria-current="page"]')`)
    await evaluate(`location.hash = '#memory'`)
    await waitFor(`document.querySelector('main.memory')?.innerText.includes('Current summaries')`)
    expect(await evaluate(`document.querySelector('main.memory')?.innerText`)).toContain("Voucher UI is done as of 2026-12-12.")
    await evaluate(`(() => {
      const project = document.querySelector('main.memory select');
      project.value = 'project/harbor';
      project.dispatchEvent(new Event('change', { bubbles: true }));
    })()`)
    await waitFor(`window.__memoryTest.filters.at(-1)?.project === 'project/harbor'`)
    const filtered = await evaluate(`document.querySelector('main.memory')?.innerText`)
    expect(filtered).toContain("Harbor voucher feature is blocked as of 2026-12-22.")
    expect(filtered).not.toContain("Voucher UI is done as of 2026-12-12.")
    await evaluate(`(() => {
      const project = document.querySelector('main.memory select');
      project.value = '';
      project.dispatchEvent(new Event('change', { bubbles: true }));
    })()`)
    await waitFor(`!window.__memoryTest.filters.at(-1)?.project`)
    const all = await evaluate(`document.querySelector('main.memory')?.innerText`)
    expect(all).toContain("Harbor voucher feature is blocked as of 2026-12-22.")
    expect(all).toContain("Voucher UI is done as of 2026-12-12.")
  }, 15_000)
})
