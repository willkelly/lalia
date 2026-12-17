// Run against a Flutter web build with LALIA_SEMANTICS=true. This tests
// the rendered accessibility tree and uses browser actions, not Dart hooks.
import { always, eventually } from "@antithesishq/bombadil";
import {
  actions, extract, getFingerprint, weighted, type ActionTemplate, type Point,
} from "@antithesishq/bombadil/browser";
import { clicks, inputs, scroll } from "@antithesishq/bombadil/browser/defaults/actions";
import { exploreSteps, startupLimit, stepLimit, unchanged } from "./progress.ts";
export * from "@antithesishq/bombadil/browser/defaults/properties";

const id = "flt-semantics-identifier";
// Selects by a whole identifier.  A conversation's id is whatever the
// directory says, so it is quoted as CSS quotes a string.
const named = (value: string) =>
  `[${id}="${value.replace(/["\\]/g, "\\$&").replace(/\n/g, "\\a ")}"]`;
// Flutter can expose both the spoken name and a tooltip on separate lines.
const caption = (element: Element) => element.textContent?.split("\n")[0];
function centre(element: Element) {
  const box = element.getBoundingClientRect();
  // Compare the actual pixel after the browser action crosses JSON.
  // Fractional centres can lose their last decimal on the round trip.
  return { x: Math.round(box.x + box.width / 2), y: Math.round(box.y + box.height / 2) };
}
function target(element: Element) {
  return { fingerprint: getFingerprint(element), point: centre(element) };
}

// The active header offers Find; the sidebar can be collapsed or omit
// the selected row. Neither the first pane nor the editor tells us which
// conversation ought to receive the next message.
function writing(document: Document) {
  const panes = Array.from(document.querySelectorAll(`[${id}^="pane:"]`));
  const headers = panes.filter(pane => Array.from(pane.querySelectorAll("[role=button]"))
    .some(b => caption(b) === "Find a conversation"));
  const selected = Array.from(document.querySelectorAll(
    `[${id}^="chat:"][aria-current=true], [${id}^="doc:"][aria-current=true]`,
  ), row => row.getAttribute(id)!);
  const pane = headers[0] ?? (panes.length === 1 ? panes[0] :
    panes.find(p => selected[0] === `chat:${p.getAttribute(id)!.slice("pane:".length)}`));
  const chat = pane?.getAttribute(id)!.slice("pane:".length);
  // A note's pane id is its encoded lalia:doc/ link. A drawer or dialog
  // removes the workspace from semantics, including the window editor.
  const controls = Array.from(document.querySelectorAll(
    ["compose", "destination", "send", "quote"].map(kind => `[${id}^="${kind}:"]`).join(","),
  ));
  const names = controls.map(c => c.getAttribute(id)!);
  const seen = { chat, selected, names };
  if (!panes.length || document.querySelector(named("dialog"))) {
    return { panes, seen, valid: !controls.length, editor: null };
  }
  if (!pane || !chat || headers.length > 1 || selected.length > 1) {
    return { panes, seen, valid: false, editor: null };
  }
  if (chat.startsWith("lalia%3Adoc/")) {
    const valid = !controls.length && selected.every(row => row.startsWith("doc:"));
    return { panes, seen, valid, editor: null };
  }
  const listed = document.querySelector(named(`chat:${chat}`));
  const active = selected[0] === `chat:${chat}` || (!listed && !selected.length);
  const control = (kind: string) => controls.find(c => c.getAttribute(id) === `${kind}:${chat}`);
  const compose = control("compose");
  const destination = control("destination");
  const send = control("send");
  const quote = control("quote");
  const fields = compose?.querySelectorAll("textarea");
  if (!active || !destination || !send || fields?.length !== 1 ||
      controls.length !== (quote ? 4 : 3) || controls.some(c => c.closest(`[${id}^="pane:"]`))) {
    return { panes, seen, valid: false, editor: null };
  }
  return { panes, seen, valid: true, editor: { chat, pane, field: fields[0], destination, send, quote } };
}

function reachable(document: Document, element: Element, { x, y } = centre(element)) {
  const hit = document.elementFromPoint(x, y);
  return element.contains(hit) || !!hit?.contains(element);
}

let excessPanes = 0;
let hiddenComposer = 0;
const view = extract(({ document, window }) => {
  const { panes, seen, valid, editor } = writing(document);
  const children = (pane: Element, prefix: string) =>
    Array.from(pane.querySelectorAll(`[${id}^="${prefix}:"]`),
      element => element.getAttribute(id)!.slice(prefix.length + 1));
  const conversations = panes.map(pane => ({
    chat: pane.getAttribute(id)!.slice("pane:".length),
    invitations: children(pane, "watch-invite"),
    messages: children(pane, "msg"),
  }));
  const owned = Array.from(document.querySelectorAll(
    `[${id}^="reaction:"], [${id}^="excerpt:"], [${id}^="actions:"]`,
  )).every(element => {
    const [, chat, message] = element.getAttribute(id)!.split(":");
    return element.closest(`[${id}^="msg:"]`)?.getAttribute(id) === `msg:${chat}:${message}`;
  });
  const controls = Array.from(document.querySelectorAll(`[${id}^="watch-action:"]`),
    element => element.getAttribute(id)!.split(":")[1]);
  const files = Array.from(document.querySelectorAll(`[${id}^="file:"]`), card => {
    const key = card.getAttribute(id)!.slice("file:".length);
    const buttons = children(card, "file-action");
    return {
      key,
      owned: card.closest(`[${id}^="pane:"]`)?.getAttribute(id) === `pane:${key.split(":")[0]}` &&
        buttons.every(b => b.slice(b.indexOf(":") + 1) === key),
      actions: buttons.map(b => b.split(":")[0]),
      transferring: !!card.querySelector(named(`file-progress:${key}`)),
    };
  });
  // Even under the other columns the field belongs to the active chat.
  // The chip and Send sit at opposite ends of the entire strip.
  const bounds = panes.map(pane => pane.getBoundingClientRect());
  const spans = !editor || (
    editor.destination.getBoundingClientRect().left < Math.min(...bounds.map(b => b.right)) &&
    editor.send.getBoundingClientRect().right > Math.max(...bounds.map(b => b.left)) &&
    editor.field.getBoundingClientRect().top >= Math.max(...bounds.map(b => b.bottom)) - 1);
  // Disabled Send lets clicks through, but must still be on screen.
  const visible = !editor || (
    spans &&
    !(window.innerWidth <= 720 && document.querySelector(named("sidebar"))) &&
    reachable(document, editor.field) && reachable(document, editor.destination) &&
    [editor.field, editor.destination, editor.send].every(element => {
      const box = element.getBoundingClientRect();
      const { x, y } = centre(element);
      return box.width > 0 && box.height > 0 &&
        x >= 0 && x < window.innerWidth && y >= 0 && y < window.innerHeight;
    }));
  // Give these actions their own weight. Otherwise a long channel list
  // can drown out all the controls on the one visible message or card.
  // Choose only live targets, including the items of an open reply menu.
  const features = Array.from(document.querySelectorAll(
    ['destination:', 'actions:', 'reaction:', 'excerpt:', 'file-action:', 'shared-file-action:',
     'watch-action:', 'sim:file', 'sim:watch-', 'sim:react', 'sim:two']
      .map(prefix => `[${id}^="${prefix}"]`).join(",") + ",[role=menuitem]",
  )).flatMap(element => {
    const hit = element.querySelector("[role=button]") ?? element;
    if (hit.getAttribute("aria-disabled") === "true") return [];
    const click = target(hit);
    const { x, y } = click.point;
    return element.contains(document.elementFromPoint(x, y)) ? [click] : [];
  });
  // Flutter can still be laying out the new viewport. Count successive
  // bad observations, even if the viewport changes again.
  const width = window.innerWidth;
  const limit = width <= 955 ? 1 : Math.max(2, Math.floor(width / 480)) * 3;
  excessPanes = panes.length > limit ? excessPanes + 1 : 0;
  hiddenComposer = visible ? 0 : hiddenComposer + 1;
  return {
    chats: conversations.map(c => c.chat),
    conversations,
    owned,
    controls,
    files,
    features,
    composer: { ...seen, valid, visible },
    field: editor && visible && !editor.field.readOnly ? target(editor.field) : null,
    width, excessPanes, hiddenComposer,
  };
});

export const uniqueConversations = always(() => {
  const { chats } = view.current;
  return new Set(chats).size === chats.length;
});
// As many columns as fit side by side, each a stack of at most three;
// a narrow window shows one conversation.
export const paneLimit = always(() => view.current.excessPanes <= 4);
export const actionsBelongToMessage = always(() => view.current.owned);
export const invitesStayInChat = always(() =>
  view.current.conversations.every(({ chat, invitations }) =>
    invitations.length <= 1 && invitations.every(target => target === chat)),
);
export const oneComposerForActiveChat = always(() => view.current.composer.valid);
export const composerInView = always(() => view.current.hiddenComposer <= 4);
export const consistentPlaybackControls = always(() => {
  const has = (op: string) => view.current.controls.includes(op);
  return !(has("play") && has("pause")) &&
    !(has("join") && (has("leave") || has("play") || has("pause") || has("set_rate")));
});
export const filesStayOnTheirCards = always(() => {
  const { files } = view.current;
  return new Set(files.map(f => f.key)).size === files.length &&
    files.every(({ owned, actions, transferring }) =>
      owned && new Set(actions).size === actions.length &&
      !(transferring && (actions.includes("export") || actions.includes("open"))));
});
// A late receipt must not append another row. A pane switch must not
// leave the old conversation's messages under the new title.
export const rowsBelongToPane = always(() =>
  view.current.conversations.every(({ chat, messages }) =>
    messages.every(key => key.startsWith(`${chat}:`)) &&
    new Set(messages).size === messages.length,
  ),
);

// Start on a fresh origin. Only allow the next browser action when Flutter
// has exposed its prerequisite. This keeps other typing, dialogs and pane
// changes out of the send observation, even across asynchronous frames.
const text = "Hello Lalia";
const answer = "A quoted reply";
// Start with two untouched conversations. Check the entire short log on
// each visit: a directed message must not also appear in the channel,
// and escaping it must not make a second delivery to Mira.
const literal = "/msg mira public hello";
const direct = "/me whispers";
const commands = [
  { input: "/join design", active: "#design", posts: [] },
  { input: `/msg mira ${direct}`, active: "@mira", posts: [direct] },
  { input: "/join design", active: "#design", posts: [] },
  { input: `/${literal}`, active: "#design", posts: [literal] },
  { input: "/query mira", active: "@mira", posts: [direct] },
  { input: "/me waves", active: "@mira", posts: [direct, "* waves"] },
  { input: "/join design", active: "#design", posts: [literal] },
];
type Step = "open" | "dismiss" | "closed" | "focus" | "typing" | "submitted" |
  "sent" | "reconnect" | "timeout" | "retry" | "confirm" |
  "react" | "toggle" | "arrivals" | "menu" | "quote" | "answer" | "reply" | "replied" |
  "invite" | "join" | "leave" | "offered" | "downloading" | "partial" |
  "cached" | "export" | "closedDemo" | "command" | "entered" | "ran" | "done";
let step: Step = "open";
let pending: { point: Point; after: Step } | null = null;
let behindDrawer: Point | null = null;
let chat = "";
let initialCount = 0;
let key = "";
let confirmed = false;
let replied = false;
let left = false;
let inspected = false;
let command = 0;
const inStep = unchanged<Step>();
const probe = extract(({ document, window, lastAction }) => {
  // Once the directed walk is complete, exploration can change any row.
  if (step === "done") return {
    step, key, confirmed, replied, left, inspected, single: true, next: null, waited: 0,
  };

  const action = typeof lastAction === "object" && lastAction;
  // Proposing an action doesn't mean the browser took it. Only advance
  // on the observed action, even if a frame is extracted more than once.
  if (action && "Click" in action && pending &&
      action.Click.point.x === pending.point.x && action.Click.point.y === pending.point.y) {
    step = pending.after;
    pending = null;
  } else if (step === "focus" && action && "TypeText" in action && action.TypeText.text === text) {
    step = "typing";
  } else if (step === "typing" && action && "PressKey" in action && action.PressKey.code === 13) {
    step = "submitted";
  } else if (step === "answer" && action && "TypeText" in action && action.TypeText.text === answer) {
    step = "reply";
  } else if (step === "reply" && action && "PressKey" in action && action.PressKey.code === 13) {
    step = "replied";
  } else if (step === "export" && action && "PressKey" in action && action.PressKey.code === 27) {
    step = "closedDemo";
  } else if (step === "command" && action && "TypeText" in action &&
      action.TypeText.text === commands[command].input) {
    step = "entered";
  } else if (step === "entered" && action && "PressKey" in action && action.PressKey.code === 13) {
    step = "ran";
  }
  const { editor } = writing(document);
  const pane = editor?.pane;
  const field = editor?.field;
  const rows = pane?.querySelectorAll(`[${id}^="msg:"]`);
  const row = rows?.[0];
  const message = row?.getAttribute(id);
  const hasText = row?.textContent.includes(text) ?? false;
  const status = row?.querySelector(`[${id}^="delivery:"]`)?.textContent;
  const button = (name: string) =>
    document.querySelector(`${named(name)} [role=button]:not([aria-disabled=true])`);
  let next: ActionTemplate = "Wait";
  function click(element: Element | null | undefined, after: Step, point?: Point) {
    if (!element) return;
    const hit = target(element);
    if (point) hit.point = point;
    next = { Click: hit };
    pending = { point: hit.point, after };
  }

  // A tap on the scrim over the composer must close the drawer without
  // focusing the covered textarea or crashing Flutter's web text input.
  const sidebar = document.querySelector(`[${id}="sidebar"]`);
  if (step === "open") {
    if (window.innerWidth !== 574 || window.innerHeight !== 703) {
      next = { SetViewport: { width: 574, height: 703 } };
    } else if (field && !sidebar && reachable(document, field)) {
      behindDrawer = target(field).point;
      click(Array.from(document.querySelectorAll("[role=button]"))
        .find(b => caption(b) === "Conversations"), "dismiss");
    }
  } else if (step === "dismiss" && sidebar && behindDrawer) {
    const { x, y } = behindDrawer;
    click(document.elementFromPoint(x, y), "closed", behindDrawer);
  } else if (step === "closed" && !sidebar && field && !field.readOnly) {
    step = "focus";
  }
  if (step === "focus" && window.innerWidth < 1200) {
    // Bring the whole simulation bar into view.
    next = { SetViewport: { width: 1280, height: 800 } };
  } else if (step === "focus" && editor && field && reachable(document, field) &&
      !field.value && !rows?.length) {
    if (field === document.activeElement) {
      chat = editor.chat;
      const summary = document.querySelector(`[${id}^="outgoing:"]`)?.getAttribute(id);
      initialCount = Number(summary?.split(":")[1]);
      next = { TypeText: { text: { Regexp: text } } };
    } else {
      next = { Click: target(field) };
    }
  }
  const sameChat = editor?.chat === chat;
  if (step === "typing" && sameChat && field?.value === text &&
      field === document.activeElement && button(`send:${chat}`)) {
    next = { PressKey: { code: 13 } };
  }
  if (step === "submitted" && sameChat && field?.value === "" &&
      document.querySelector(named(`outgoing:${initialCount + 1}:${chat}`)) &&
      message?.startsWith(`msg:${chat}:`) && hasText) {
    key = message;
    step = "sent";
  }

  // Include the frame that confirms the retry. Opening the reply menu
  // later hides the underlying messages from the accessibility tree.
  const single = !key || confirmed || (sameChat && rows?.length === 1 && message === key && hasText);
  if (step === "sent" && status === "Queued on this device") {
    click(button("sim:online"), "reconnect");
  } else if ((step === "sent" || step === "reconnect") && status === "Sending…") {
    click(button("sim:timeout"), "timeout");
  } else if (step === "timeout" && status === "No confirmation" && row) {
    click(Array.from(row.querySelectorAll("[role=button]"))
      .find(b => caption(b) === "Retry"), "retry");
  } else if (step === "retry" && status === "Retrying…") {
    click(button("sim:confirm"), "confirm");
  } else if (step === "confirm" && single && !status) {
    confirmed = true;
    click(button("sim:react"), "react");
  }

  // Act on the row that survived the retry. A reaction from another
  // member and our own must share a chip, not append a second message.
  const chip = row?.querySelector(named(`reaction:${key.slice(4)}:❤️`));
  const label = (e: Element | null | undefined) =>
    `${e?.textContent ?? ""} ${e?.getAttribute("aria-label") ?? ""}`;
  const quote = editor?.quote;
  if (step === "react" && label(chip).includes("Add yours")) {
    click(chip, "toggle");
  } else if (step === "toggle" && rows?.length === 1 && message === key &&
      label(chip).includes("2 people") && label(chip).includes("Remove yours")) {
    click(button("sim:two"), "arrivals");
  } else if (step === "arrivals" && sameChat && rows?.length === 3 &&
      label(pane).includes("one more thing") && label(pane).includes("never mind, found it")) {
    // Reply to the first row after two newer messages have arrived.
    click(pane?.querySelector(named(key))?.querySelector(named(`actions:${key.slice(4)}`)), "menu");
  } else if (step === "menu") {
    const items = Array.from(document.querySelectorAll("[role=menuitem]"));
    if (items.some(e => label(e).includes("Sent to a peer"))) {
      click(items.find(e => label(e).trim() === `Reply in ${chat}`), "quote");
    }
  } else if (step === "quote" && sameChat && label(quote).includes(text) && field) {
    if (field === document.activeElement) step = "answer";
    else click(field, "answer");
  }
  if (step === "answer" && sameChat && field === document.activeElement &&
      !field?.value && label(quote).includes(text)) {
    next = { TypeText: { text: { Regexp: answer } } };
  } else if (step === "reply" && sameChat && field === document.activeElement &&
      field?.value === answer && label(quote).includes(text) && button(`send:${chat}`)) {
    next = { PressKey: { code: 13 } };
  } else if (step === "replied" && sameChat && rows?.length === 4 && !quote && !field?.value) {
    const parent = pane?.querySelector(named(key));
    const child = Array.from(rows).find(r => label(r).includes(answer));
    const childKey = child?.getAttribute(id)?.slice(4);
    const excerpt = child?.querySelector(named(`excerpt:${childKey}`));
    if (parent && child && parent !== child && label(excerpt).includes(text) &&
        pane?.querySelectorAll(`[${id}^="excerpt:"]`).length === 1 &&
        parent.querySelector(named(`reaction:${key.slice(4)}:❤️`))) {
      replied = true;
      // The watch simulator follows the file controls in the horizontal bar.
      if (window.innerWidth < 2600) next = { SetViewport: { width: 2600, height: 900 } };
      else click(button("sim:watch-offer"), "invite");
    }
  } else if (step === "invite" && pane?.querySelector(named(`watch-invite:${chat}`))) {
    click(button("watch-action:join"), "join");
  } else if (step === "join" && document.querySelector(named("watch")) &&
      !button("watch-action:play") && !button("watch-action:pause") && !button("watch-action:set_rate")) {
    click(button("watch-action:leave"), "leave");
  } else if (step === "leave" && !document.querySelector(named("watch")) && sameChat) {
    left = true;
    click(button("sim:file"), "offered");
  }

  // The example file is in a different conversation. A partial download
  // must not expose a usable copy. Demo saves must explain the absence
  // of real bytes and return to that same card on Escape.
  const sample = "#dev:mira:case";
  const card = document.querySelector(named(`file:${sample}`));
  const statusText = label(card);
  const dialog = document.querySelector(named("dialog"));
  if (step === "offered" && statusText.includes("case.zip") &&
      statusText.includes("24 MB") && statusText.includes("Not downloaded")) {
    click(button(`file-action:download:${sample}`), "downloading");
  } else if (step === "downloading" && button(`file-action:cancel:${sample}`)) {
    click(button("sim:file-step"), "partial");
  } else if (step === "partial" && statusText.includes("8 of 24 MB") &&
      card?.querySelector(named(`file-progress:${sample}`))) {
    click(button("sim:file-finish"), "cached");
  } else if (step === "cached" && statusText.includes("On this device")) {
    click(button(`file-action:export:${sample}`), "export");
  } else if (step === "export" && label(dialog).includes("case.zip") &&
      label(dialog).includes("no copy was saved") && !document.querySelector(named("file-export-path"))) {
    next = { PressKey: { code: 27 } };
  } else if (step === "closedDemo" && !dialog && statusText.includes("On this device")) {
    if (window.innerWidth !== 1280) next = { SetViewport: { width: 1280, height: 800 } };
    else {
      inspected = true;
      step = "command";
    }
  }

  if (step === "ran" && editor?.chat === commands[command].active && field?.value === "" && rows) {
    // Match a whole spoken body, not a substring: //msg contains /msg,
    // and the direct message itself starts with a literal command.
    const posts = commands[command].posts;
    const hasBody = (post: string) => Array.from(rows).some(r =>
      Array.from(r.querySelectorAll("*")).some(e =>
        e.textContent === post || e.getAttribute("aria-label") === post));
    if (rows.length === posts.length && posts.every(hasBody)) {
      command += 1;
      step = command === commands.length ? "done" : "command";
    }
  }
  const source = command === 0 ? "#dev" : commands[command - 1].active;
  if ((step === "command" || step === "entered") && editor?.chat === source &&
      field && !field.readOnly && reachable(document, field)) {
    const { input } = commands[command];
    const send = button(`send:${source}`);
    const name = input.startsWith("//") ? `Send to ${source}` : "Run command";
    if (step === "command" && !field.value) {
      next = field === document.activeElement
        ? { TypeText: { text: { Regexp: input } } }
        : { Click: target(field) };
    } else if (step === "entered" && field === document.activeElement &&
        field.value === input && send && label(send).includes(name)) {
      next = { PressKey: { code: 13 } };
    }
  }
  return {
    step, key, next, confirmed, replied, left, inspected, single, waited: inStep(step),
    menu: step === "menu" ? Array.from(document.querySelectorAll("[role=menuitem]"), label) : [],
    observed: { status, chip: label(chip), quote: label(quote), statusText,
      command: inspected && { input: commands[command]?.input, chat: editor?.chat,
        draft: field?.value, send: label(editor?.send), rows: Array.from(rows ?? [], label) },
      controls: Array.from(document.querySelectorAll(`[${id}^="watch-action:"]`),
        e => e.getAttribute(id)) },
  };
});

export const directedWalkAdvances = always(() =>
  probe.current.waited <= (probe.current.step === "open" ? startupLimit : stepLimit));
export const canComposeAfterDrawer = eventually(() =>
  !["open", "dismiss", "closed"].includes(probe.current.step) && !!view.current.field,
);
export const sendsAndClears = eventually(() => probe.current.key !== "");
export const confirmsRetry = eventually(() => probe.current.confirmed);
export const reactsAndReplies = eventually(() => probe.current.replied);
export const canJoinAndLeave = eventually(() => probe.current.left);
export const canDownloadAndInspectSample = eventually(() => probe.current.inspected);
export const commandsAndLiteralSlashes = eventually(() => probe.current.step === "done");
export const retryPreservesRow = always(() => probe.current.single);

// However the window was left by random actions, a person can get back
// to writing: Escape closes whatever is open, a composer takes focus and
// text, another conversation opens from the list, and the draft is still
// there on return. Run that as a short scripted check between stretches
// of exploration. Repeatedly observing a step with no way out fails the run.
type Check = "explore" | "escape" | "focus" | "type" | "typed" | "list" |
  "away" | "home" | "back";
let check: Check = "explore";
let waited = 0;
let cycle = 0;
let escapes = 0;
let checks = 0;
let marker = "";
let draft = "";
let home = "";
let away = "";
let expect: { point: Point; after: Check } | null = null;
// Whether the picker has been asked for the conversation to return to.
let asked = false;
// Whether the way back has fallen to the picker: it then stays with it.
let picking = false;

// A virtualized log can be scrolled away from the new post. The simulator
// counts actual outgoing text rows across *all* chats, including hidden ones.
// Sample before the key, not after Flutter has already cleared the field.
type Delivery = { chat: string; summary: string; draft: string; quoted: boolean };
let armed: Delivery | null = null;
let sending: (Delivery & { observations: number }) | null = null;
const health = extract(({ document, window, lastAction }) => {
  // The send check above owns the window until it has finished. An
  // extractor may not read another's cell; `step` is the same fact.
  if (step === "done") cycle++;
  const idle = {
    check, checks, cycle, waited: 0, next: null as ActionTemplate | null, seen: null,
  };
  if (step !== "done") return idle;
  waited++;
  // One click moves the check one step: entering a step uses it up.
  let clicked = false;
  const enter = (to: Check) => {
    // A click that leaves the walk in the same step (opening the list or
    // the picker) does not reset its count.
    if (to !== check) {
      waited = 0;
      asked = false;
      picking = false;
    }
    check = to;
    expect = null;
    clicked = false;
  };
  const action = typeof lastAction === "object" && lastAction;
  const { panes, editor } = writing(document);
  if (check === "explore") {
    const summary = document.querySelector(`[${id}^="outgoing:"]`)?.getAttribute(id);
    const pressed = action && "PressKey" in action && action.PressKey.code === 13;
    if (pressed && armed) sending = { ...armed, observations: 0 };
    armed = null;
    if (sending) {
      // Even a disabled Enter needs a subsequent observation: its expected
      // state already matches the frame preceding the key.
      if (pressed || summary !== sending.summary || editor?.chat !== sending.chat ||
          editor.field.value !== sending.draft || !!editor.quote !== sending.quoted) {
        sending.observations++;
        return { ...idle, next: "Wait" as ActionTemplate,
          routing: { sending, summary, active: editor?.chat,
            draft: editor?.field.value, quoted: !!editor?.quote } };
      }
      sending = null;
    }
    if (waited <= exploreSteps) {
      // This includes Enter from the default inputs generator. Commands
      // with distinct destinations are checked in the directed walk above.
      if (!pressed && editor && editor.field === document.activeElement &&
          !editor.field.readOnly && editor.field.value.trim() &&
          (!editor.field.value.startsWith("/") || editor.field.value.startsWith("//"))) {
        // A disabled Send must leave the log, draft and reply untouched.
        const enabled = editor.send.querySelector("[role=button]:not([aria-disabled=true])");
        const count = Number(summary?.split(":")[1]);
        armed = {
          chat: editor.chat,
          summary: enabled ? `outgoing:${count + 1}:${editor.chat}` : summary ?? "",
          draft: enabled ? "" : editor.field.value,
          quoted: !enabled && !!editor.quote,
        };
      }
      return idle;
    }
    escapes = 0;
    marker = `zq${checks}x`;
    enter("escape");
  }
  clicked = !!action && "Click" in action && !!expect &&
    action.Click.point.x === expect.point.x && action.Click.point.y === expect.point.y;
  let next: ActionTemplate = "Wait";
  const click = (element: Element | null | undefined, after: Check) => {
    if (!element) return;
    const hit = target(element);
    next = { Click: hit };
    expect = { point: hit.point, after };
  };
  // The box a scrolled list shows its rows through, if the element is in one.
  const frame = (element: Element) => {
    for (let e = element.parentElement; e; e = e.parentElement) {
      if (window.getComputedStyle(e).overflowY !== "visible") return e.getBoundingClientRect();
    }
    return null;
  };
  const shown = (element: Element) => {
    const p = centre(element);
    const box = frame(element);
    return p.x >= 0 && p.x < window.innerWidth && p.y >= 0 && p.y < window.innerHeight &&
      (!box || (p.y > box.top && p.y < box.bottom)) &&
      reachable(document, element, p);
  };
  const field = editor && !editor.field.readOnly && shown(editor.field) ? editor.field : null;
  const listed = Array.from(document.querySelectorAll(`[${id}^="chat:"]`));
  const rows = listed.filter(shown);
  const row = (chat: string) => rows.find(r => r.getAttribute(id) === `chat:${chat}`);
  const button = (name: string) => Array.from(document.querySelectorAll("[role=button]"))
    .find(b => caption(b) === name && shown(b));
  const drawer = () => button("Conversations");
  const open = panes.map(pane => pane.getAttribute(id)!.slice("pane:".length));
  // The list does not show every conversation; the picker has them all.
  // Opening it leaves the walk in the step [stay].
  const summon = (stay: Check) => {
    // A drawer covers the destination button. Put it away first.
    if (editor && shown(editor.destination)) click(editor.destination, stay);
    else next = { PressKey: { code: 27 } };
  };
  const find = (chat: string) => {
    picking = true;
    const found = document.querySelector(named(`picker:${chat}`));
    const query = document.querySelector(`[${id}="picker-query"]`);
    // The demo's display names are its raw ids, not their semantics escapes.
    const name = chat.replace(/%3A/g, ":").replace(/%25/g, "%");
    if (action && "TypeText" in action && action.TypeText.text === name) asked = true;
    if (found && shown(found)) {
      click(found, "back");
    } else if (!query) {
      summon("home");
    } else if (!asked && query.contains(document.activeElement)) {
      next = { TypeText: { text: { Regexp: name.replace(/[\\^$.*+?()[\]{}|#@-]/g, "\\$&") } } };
    }
  };
  // Switching to an already open pane must also retarget the editor.
  const elsewhere = () => {
    picking = true;
    const asking = document.querySelector(`[${id}="picker-query"]`);
    const choices = Array.from(document.querySelectorAll(`[${id}^="picker:"]`))
      .filter(c => c.getAttribute(id) !== `picker:${home}`);
    const choice = choices.find(shown);
    const box = choices.length ? frame(choices[0]) : null;
    if (choice) {
      away = choice.getAttribute(id)!.slice("picker:".length);
      click(choice, "away");
    } else if (!asking) {
      summon("list");
    } else if (box) {
      next = { ScrollDown: {
        origin: { x: box.x + box.width / 2, y: box.y + box.height / 2 },
        distance: box.height / 2,
      } };
    }
  };

  if (check === "escape") {
    if (action && "PressKey" in action && action.PressKey.code === 27 && expect) {
      escapes += 1;
      expect = null;
    }
    // Escape closes one layer at a time; however many there were, it must
    // come back to somewhere to write or to the list within the step.
    const ground = rows.length > 0 || drawer() || field || button("Find a conversation");
    if (escapes < 2 || !ground) {
      next = { PressKey: { code: 27 } };
      expect = { point: { x: 0, y: 0 }, after: "escape" };
    } else {
      enter("focus");
    }
  }
  if (check === "focus") {
    if (editor && field) {
      home = editor.chat;
      if (field === document.activeElement) enter("type");
      else click(field, "type");
    } else {
      // From a note use the list. An empty narrow window has only Find.
      const choice = Array.from(document.querySelectorAll(`[${id}^="picker:"]`)).find(shown);
      click(rows[0] ?? drawer() ?? choice ?? button("Find a conversation"), "focus");
    }
  }
  const atHome = editor?.chat === home;
  if (check === "type") {
    if (action && "TypeText" in action && action.TypeText.text === marker) {
      enter("typed");
    } else if (atHome && field && field === document.activeElement) {
      next = { TypeText: { text: { Regexp: marker } } };
    }
  }
  if (check === "typed" && atHome && field?.value.includes(marker)) {
    draft = field.value;
    enter("list");
  }
  // An opening click stays in this step. If its result is already visible,
  // use it now instead of spending another action on Wait.
  if (clicked && expect!.after === check &&
      (picking ? document.querySelector(named("picker-query")) : rows.length)) {
    enter(check);
  }
  if (check === "list") {
    // Alternate the destination picker with the sidebar (a drawer when narrow).
    const other = rows.find(r => r.getAttribute(id) !== `chat:${home}`);
    if (clicked) {
      enter(expect!.after);
    } else if (picking || checks % 2 === 0) {
      elsewhere();
    } else if (other) {
      away = other.getAttribute(id)!.slice("chat:".length);
      click(other, "away");
    } else {
      const list = drawer();
      if (list && !rows.length) click(list, "list");
      else elsewhere();
    }
  }
  // The shared field must change contents as well as destination.
  const leaked = ["away", "home", "back"].includes(check) && !atHome &&
    !!editor?.field.value.includes(marker);
  if (check === "away" && editor?.chat === away && field && !leaked) enter("home");
  if (check === "home") {
    if (clicked) {
      enter(expect!.after);
    } else if (row(home)) {
      click(row(home), "back");
    } else {
      // Narrow, the list is behind its button; the picker finds the rest.
      const list = drawer();
      const hidden = listed.find(r => r.getAttribute(id) === `chat:${home}`);
      const box = hidden && frame(hidden);
      if (picking) {
        find(home);
      } else if (list && !rows.length) {
        click(list, "home");
      } else if (hidden && box) {
        // In the list but scrolled out of it: scroll towards it.
        const scroll = {
          origin: { x: box.x + box.width / 2, y: box.y + box.height / 2 },
          distance: box.height / 2,
        };
        next = target(hidden).point.y > box.top ? { ScrollDown: scroll } : { ScrollUp: scroll };
      } else {
        find(home);
      }
    }
  }
  // Back means writing there again, not only that it is on screen.
  if (check === "back" && atHome && field && field === document.activeElement &&
      field.value === draft) {
    checks += 1;
    enter("explore");
    cycle = 0;
    return { check, checks, cycle, waited, next: null, seen: null };
  }
  return {
    check, checks, cycle, waited, next,
    // What a failed step was looking at.
    seen: { home, away, open, rows: rows.length, draft, leaked,
      destination: editor?.chat, value: editor?.field.value,
      active: `${document.activeElement?.tagName} ${
        document.activeElement?.closest(`[${id}]`)?.getAttribute(id)}`,
      width: window.innerWidth,
      idents: Array.from(document.querySelectorAll(`[${id}]`),
        e => e.getAttribute(id)).slice(0, 14),
      buttons: Array.from(document.querySelectorAll("[role=button]"),
        e => e.textContent).slice(0, 14),
      href: window.location.href,
    },
  };
});

// Bound both retries of one step and the whole cycle between successes.
export const staysResponsive = always(() => health.current.waited <= stepLimit);
export const enterSendsOnceToShownChat = always(() => {
  const result = health.current;
  return !("routing" in result) || result.routing.sending.observations <= stepLimit;
});
export const draftStaysInChat = always(() => !health.current.seen?.leaked);
export const canAlwaysWriteAndSwitch = always(() =>
  health.current.cycle <= exploreSteps + 9 * stepLimit);

const focusComposer = actions(() => view.current.field ? [{ Click: view.current.field }] : []);
const featureClicks = actions(() => view.current.features.map(Click => ({ Click })));

const explore = weighted([
  [8, clicks],
  [6, featureClicks],
  [4, focusComposer],
  [6, inputs],
  [2, scroll],
  [1, { PressKey: { code: 13 } }],
  [1, { PressKey: { code: 27 } }],
  [1, { SetViewport: { width: [390, 1350], height: [570, 950] } }],
  // Expose the right-hand side of the horizontal simulation bar too.
  [1, { SetViewport: { width: [2600, 3600], height: [680, 950] } }],
  [1, "Wait"],
]);

export const interact = actions(() => {
  const next = probe.current.next ?? health.current.next;
  return next ? [next] : explore.generate();
});
