// Run with ux/offline --network. The fixture supplies only wire snapshots;
// all interactions and observations here use the rendered accessibility tree.
import { always, eventually } from "@antithesishq/bombadil";
import {
  actions, extract, getFingerprint, type ActionTemplate,
} from "@antithesishq/bombadil/browser";
import { exploreSteps, startupLimit, stepLimit, unchanged } from "./progress.ts";
export * from "@antithesishq/bombadil/browser/defaults/properties";

const id = "flt-semantics-identifier";
const discord = "#discord-11-22";
const native = `#native-${"9".repeat(64)}`;
const sam = "2".repeat(64);
const dm = `@${sam}`;
const film = `#general:${"b".repeat(64)}:${"e".repeat(64)}`;
const encore = `${native}:${"b".repeat(64)}:${"5".repeat(64)}`;
const photo = `#general:${"b".repeat(64)}:${"4".repeat(64)}`;
const folder = "/private/Rehearsal";
const score = `#general:note-${"6".repeat(32)}`;
const noteDraft = "Original rehearsal draft";
const privateCommand = "/msg Sam Private rehearsal";
const unfinished = "Still typing";
const draft = "Only a draft";
const post = "Ready for rehearsal";
type Stage = "open" | "members" | "general" | "garden" | "draft" | "blocked" |
  "friends" | "search" | "expand" | "block" | "unblock" | "message" |
  "stopped" | "cancel" | "review" | "continue" | "returned" | "apply" | "recovered" |
  "confirmBlock" | "confirmUnblock" |
  "dial" | "listening" | "talking" | "leave" | "hungUp" |
  "invalid" | "submitInvalid" | "correct" | "runQuery" | "queried" | "narrow" | "wide" |
  "openNew" | "openDM" | "composeDM" | "attachDM" | "privateAudience" | "public" | "submitDM" | "sentDM" |
  "older" | "newer" | "restored" |
  "download" | "cancelFile" | "preview" | "hideImage" | "folders" | "path" | "discard" | "back" |
  "editOriginal" | "newNote" | "title" | "shareNote" | "score" | "hidden" | "shown" | "original" |
  "name" | "create" | "studio" | "dismissed" | "attach" | "audience" | "shared" | "send" | "posted" | "orchard" | "home" |
  "explore" | "escape" | "sidebar" | "return" | "write" | "enter" | "receive";
let stage: Stage = "open";
let pending: { action: string; after: Stage } | null = null;
let trips = 0;
const inStage = unchanged<Stage>();
const sinceTrip = unchanged<number>();
let marker = 0;
let armed: { chat: string; text: string } | null = null;
let sending: { chat: string; text: string; observations: number } | null = null;

const probe = extract(({ document, window, lastAction }) => {
  if (pending && typeof lastAction === "object" && lastAction && pending.action in lastAction) {
    stage = pending.after;
    pending = null;
  }
  const find = (name: string) => document.querySelector(`[${id}="${name}"]`);
  const label = (element: Element | null) =>
    `${element?.textContent ?? ""} ${element?.getAttribute("aria-label") ?? ""}`;
  const editors = document.querySelectorAll(`[${id}^="compose:"]`);
  const chat = editors[0]?.getAttribute(id)?.slice("compose:".length);
  const field = editors[0]?.querySelector("textarea");
  const original = find("note:#general:notes")?.querySelector("textarea");
  const log = find(`pane:${chat}`);
  const rows = log?.querySelectorAll(`[${id}^="msg:"]`);
  const gap = log?.querySelector(`[${id}^="direct-gap:"]`) ?? null;
  // Flutter exposes static text as DOM content or an accessible name.
  // Measure the body itself, not a parent containing the timestamp.
  const reply = rows?.[0];
  const words = stage === "narrow" && reply &&
    Array.from(reply.querySelectorAll("flt-semantics")).find(e =>
      label(e).trim().startsWith("Rehearsal reply 2:"));
  const narrow = words && reply ? {
    row: reply.getBoundingClientRect().width,
    height: words.getBoundingClientRect().height,
    indent: words.getBoundingClientRect().left - reply.getBoundingClientRect().left,
  } : null;
  // A continuation may omit the painted prefix, but its own accessible
  // subtree must still identify the speaker and the local time.
  const missingAttribution = Array.from(document.querySelectorAll(`[${id}^="msg:"]`))
    .filter(row => {
      const spoken = [label(row), ...Array.from(row.querySelectorAll("[aria-label]"),
        e => e.getAttribute("aria-label"))].join(" ");
      const author = spoken.includes("From the garden") ? "Eli" :
        /(?:Pong|Follow-up) \d+x|Rehearsal reply|Rehearsal\.(mkv|png)/.test(spoken) ? "Sam" : "Em";
      return !spoken.includes(author) || !/\d\d:\d\d/.test(spoken);
    }).map(row => label(row));
  const send = find(`send:${chat}`);
  const enabled = send?.querySelector("[role=button]:not([aria-disabled=true])");
  const imported = chat === discord && rows?.length === 1 &&
    label(rows[0]).includes("From the garden") && label(send).includes("Incoming only");
  const posted = chat === native && rows?.length === 2 && Array.from(rows).some(row => label(row).includes(post));
  const card = find(`file:${film}`);
  const invite = find("watch-invite:#general");
  const studio = find(`watch-invite:${native}`);
  const reprise = find(`file:${encore}`);
  const download = find(`file-action:download:${film}`);
  const cancel = find(`file-action:cancel:${film}`);
  const photoCard = find(`file:${photo}`);
  const show = find(`file-action:preview:${photo}`);
  const hide = find(`file-action:hide-image:${photo}`);
  const image = find(`file-image:${photo}`);
  let next: ActionTemplate = "Wait";
  const choices: ActionTemplate[] = [];
  const target = (e: Element) => {
    const box = e.getBoundingClientRect();
    const point = { x: Math.round(box.x + box.width / 2), y: Math.round(box.y + box.height / 2) };
    return { fingerprint: getFingerprint(e), point };
  };
  const click = (e: Element | null, after: Stage) => {
    if (!e) return;
    next = { Click: target(e) };
    pending = { action: "Click", after };
  };
  const press = (code: number, after: Stage) => {
    next = { PressKey: { code } };
    pending = { action: "PressKey", after };
  };
  const type = (input: HTMLTextAreaElement | HTMLInputElement | null | undefined,
      text: string, after: Stage) => {
    if (!input || input.value || input.readOnly) return;
    if (input !== document.activeElement) return click(input, stage);
    next = { TypeText: { text: { Regexp: text } } };
    pending = { action: "TypeText", after };
  };
  // The fixture checks every submission, even to a hidden conversation.
  // Here check the actual rendered rows, not just the submission receipt.
  const destination = trips % 2 ? "#general" : native;
  const ping = `Ping ${trips}x`;
  const pong = `Pong ${trips}x`;
  const visibleOnce = (text: string) => {
    const matches = Array.from(document.querySelectorAll(`[${id}^="msg:"]`))
      .filter(row => label(row).includes(text));
    if (matches.length !== 1 || !log?.contains(matches[0])) return false;
    const box = matches[0].getBoundingClientRect();
    const pane = log.getBoundingClientRect();
    return box.width > 0 && box.height > 0 &&
      box.top >= Math.max(0, pane.top) && box.bottom <= Math.min(window.innerHeight, pane.bottom);
  };
  // Only an observed key, not a proposed action, starts an observation.
  // Hold the UI still until the submitted marker appears in its own pane.
  if (armed && typeof lastAction === "object" && lastAction &&
      "PressKey" in lastAction && lastAction.PressKey.code === 13) {
    sending = { ...armed, observations: 0 };
  }
  armed = null;
  if (sending && chat === sending.chat && field?.value === "" && visibleOnce(sending.text)) {
    sending = null;
  }
  const tag = chat === native ? "N" : chat === "#general" ? "G" : null;
  const waited = inStage(stage);
  if (sending) {
    sending.observations++;
  } else if (stage === "explore") {
    if (waited < exploreSteps) {
      // Bombadil chooses from live controls, keys and viewports. Leave the
      // UI wherever the walk takes it, including open menus and dialogs.
      for (const e of document.querySelectorAll(
        ["chat:", "compose:", "destination:", "picker:", "members:", "pane-actions:",
          "show-friends", "show-chat", "member:", "message-member:", "new-message",
          "actions:", "new-channel"].map(prefix => `[${id}^="${prefix}"]`).join(","))) {
        const hit = target(e);
        const at = document.elementFromPoint(hit.point.x, hit.point.y);
        if (at && (e.contains(at) || at.contains(e))) choices.push({ Click: hit });
      }
      choices.push({ PressKey: { code: 27 } }, { PressKey: { code: 9 } },
        { SetViewport: { width: [360, 1500], height: [570, 950] } });
      if (field && field === document.activeElement && !field.readOnly && chat) {
        if (tag && !field.value) {
          choices.push({ TypeText: { text: { Regexp: `Walk ${tag}${++marker} [a-z]{1,8}x` } } });
        } else if (tag && enabled && field.value.startsWith(`Walk ${tag}`)) {
          armed = { chat, text: field.value };
          choices.push({ PressKey: { code: 13 } });
        } else if (imported && !enabled && field.value === draft) {
          choices.push({ PressKey: { code: 13 } });
        }
      }
    } else {
      press(27, "escape");
    }
  } else if (stage === "escape") {
    press(27, "sidebar");
  } else if (stage === "narrow") {
    if (narrow && narrow.row > 0 && narrow.row <= 370 && narrow.height > 25) {
      next = { SetViewport: { width: 1280, height: 800 } };
      pending = { action: "SetViewport", after: "wide" };
    }
  } else if (window.innerWidth !== 1280) {
    next = { SetViewport: { width: 1280, height: 800 } };
  } else if (stage === "open" && chat === "#general") {
    click(find("members:#general"), "members");
  } else if (stage === "members" && find("members-dialog") &&
      document.querySelectorAll(`[${id}^="member:"]`).length === 2 &&
      label(find(`member:${sam}`)).includes("Sam") && !find("review-recovery")) {
    click(find(`stop-block-wait:${"d".repeat(64)}`), "stopped");
  } else if (stage === "stopped") {
    click(find("review-recovery"), "cancel");
  } else if (stage === "cancel" && find("block-review-title")) {
    press(27, "review");
  } else if (stage === "review" && find("members-dialog")) {
    click(find("review-recovery"), "continue");
  } else if (stage === "continue") {
    click(find("confirm-block-settings"), "returned");
  } else if (stage === "returned" && !find(`message-member:${sam}`) &&
      label(find(`member:${sam}`)).includes("Blocked after reset")) {
    click(find("review-recovery"), "apply");
  } else if (stage === "apply") {
    click(find("confirm-block-settings"), "recovered");
  } else if (stage === "recovered" && find(`message-member:${sam}`)) {
    press(27, "friends");
  } else if (stage === "friends" && chat === "#general") {
    click(find("show-friends"), "search");
  } else if (stage === "search" && find("friends-directory")) {
    type(find("members-query")?.querySelector("input"), "Sam", "expand");
  } else if (stage === "expand" && document.querySelectorAll(`[${id}^="member:"]`).length === 1 &&
      label(find(`member:${sam}`)).includes("2 devices")) {
    click(find(`member:${sam}`), "block");
  } else if (stage === "block" && find(`message-member:${sam}`)) {
    click(find(`block-member:${sam}`), "confirmBlock");
  } else if (stage === "confirmBlock") {
    click(find("confirm-block-settings"), "unblock");
  } else if (stage === "unblock" && !find(`message-member:${sam}`) && !find(`call-member:${sam}`)) {
    click(find(`unblock-member:${sam}`), "confirmUnblock");
  } else if (stage === "confirmUnblock") {
    click(find("confirm-block-settings"), "message");
  } else if (stage === "message" && find(`message-member:${sam}`)) {
    click(find(`call-member:${sam}`), "dial");
  } else if (stage === "dial" && label(find("voice-status")).includes("Sam") &&
      label(find("voice-status")).includes("Only your two accounts") && !find("voice:unmute")) {
    click(find("voice:dial"), "listening");
  } else if (stage === "listening" && label(find("voice-status")).includes("Listening · Muted") &&
      label(find("voice-status")).includes("Mono (echo control)")) {
    click(find("voice:unmute"), "talking");
  } else if (stage === "talking" && label(find("voice-status")).includes("Mic on")) {
    click(find("voice:mute"), "leave");
  } else if (stage === "leave" && label(find("voice-status")).includes("Listening · Muted")) {
    click(find("voice:leave"), "hungUp");
  } else if (stage === "hungUp" && !find("voice-status") &&
      find("members-query")?.querySelector("input")?.value === "Sam") {
    click(find("show-chat"), "invalid");
  } else if (stage === "invalid" && chat === "#general") {
    type(field, "/query Sa", "submitInvalid");
  } else if (stage === "submitInvalid" && field?.value === "/query Sa") {
    press(13, "correct");
  } else if (stage === "correct" && find("command-error:#general") &&
      field?.value === "/query Sa" && field === document.activeElement) {
    next = { TypeText: { text: { Regexp: "m" } } };
    pending = { action: "TypeText", after: "runQuery" };
  } else if (stage === "runQuery" && field?.value === "/query Sam" && !find("command-error:#general")) {
    press(13, "queried");
  } else if (stage === "queried" && chat === dm && rows?.length === 1 &&
      visibleOnce("Rehearsal reply 2") &&
      label(gap).includes("1 earlier message from this device not received")) {
    next = { SetViewport: { width: 370, height: 720 } };
    pending = { action: "SetViewport", after: "narrow" };
  } else if (stage === "wide" && chat === dm && visibleOnce("Rehearsal reply 2")) {
    click(find("chat:#general"), "openNew");
  } else if (stage === "openNew" && chat === "#general") {
    click(find("new-message"), "openDM");
  } else if (stage === "openDM" && find("members-dialog")) {
    click(find(`message-member:${sam}`), "composeDM");
  } else if (stage === "composeDM" && chat === dm) {
    type(field, unfinished, "attachDM");
  } else if (stage === "attachDM" && chat === dm && field?.value === unfinished) {
    click(find(`attach:${dm}`), "privateAudience");
  } else if (stage === "privateAudience" && find("file-offer-path") &&
      label(find("dialog")).includes("Sharing privately with") &&
      label(find("dialog")).includes("Devices on both accounts can download and keep a copy.") &&
      !label(find("dialog")).includes("Everyone in this network") &&
      !find("folders-attach") && !find("library-open")) {
    press(27, "public");
  } else if (stage === "public" && field?.value === unfinished) {
    click(find("chat:#general"), "submitDM");
  } else if (stage === "submitDM" && chat === "#general" && !rows?.length) {
    type(field, privateCommand, "sentDM");
  } else if (stage === "sentDM" && field?.value === privateCommand && field === document.activeElement) {
    press(13, "older");
  } else if (stage === "older" && chat === dm && visibleOnce("Private rehearsal") &&
      !gap && rows?.length === 3 && visibleOnce("Rehearsal reply 1") &&
      visibleOnce("Rehearsal reply 2") &&
      field?.value === unfinished && field === document.activeElement) {
    press(38, "newer");
  } else if (stage === "newer" && field?.value === privateCommand) {
    press(40, "restored");
  } else if (stage === "restored" && chat === dm && field?.value === unfinished) {
    click(find("chat:#general"), "general");
  } else if (stage === "general" && chat === "#general" && rows?.length === 1 &&
      invite && card?.contains(invite) && invite.contains(find("watch-action:join")) &&
      invite.contains(find("watch-action:dismiss")) && download && !cancel) {
    click(find("watch-action:dismiss"), "download");
  } else if (stage === "download" && invite?.contains(find("watch-action:reopen")) && !cancel) {
    click(download, "cancelFile");
  } else if (stage === "cancelFile" && !download) {
    click(cancel, "preview");
  } else if (stage === "preview" && download && !cancel && !image && !hide) {
    click(show, "hideImage");
  } else if (stage === "hideImage" && image && !show) {
    click(hide, "folders");
  } else if (stage === "folders" && show && !image && !hide) {
    click(find("folders:#general"), "path");
  } else if (stage === "path") {
    type(find("folder-source-path")?.querySelector("input"), folder, "discard");
  } else if (stage === "discard" && label(find("folder-source-shown")).includes(folder)) {
    press(27, "back");
  } else if (stage === "back" && !find("folder-source-path") && chat === "#general" &&
      field?.value === "" && invite?.contains(find("watch-action:reopen")) && download &&
      label(find(`chat:${discord}`)).includes("#garden")) {
    click(find("doc:#general:notes"), "editOriginal");
  } else if (stage === "editOriginal") {
    type(original, noteDraft, "newNote");
  } else if (stage === "newNote" && original?.value === noteDraft) {
    click(find("new-note"), "title");
  } else if (stage === "title" &&
      label(find("dialog")).includes("Everyone in General can read and edit this note.")) {
    type(find("note-title")?.querySelector("input"), "Score", "shareNote");
  } else if (stage === "shareNote" && find("note-title")?.querySelector("input")?.value === "Score") {
    press(13, "score");
  } else if (stage === "score" && find(`note:${score}`) &&
      label(find(`doc:${score}`)).includes("Score") &&
      label(find(`note-status:${score}`)).includes("Waiting to sync")) {
    click(find(`note-hide:${score}`), "hidden");
  } else if (stage === "hidden" && !find(`doc:${score}`) && find(`note:${score}`)) {
    click(find(`note-hide:${score}`), "shown");
  } else if (stage === "shown" && label(find(`doc:${score}`)).includes("Score")) {
    click(find("doc:#general:notes"), "original");
  } else if (stage === "original" && original?.value === noteDraft &&
      !find(`note:${score}`) && label(find("doc:#general:notes")).includes("Notes")) {
    click(find(`chat:${discord}`), "garden");
  } else if (stage === "garden" && imported) {
    type(field, draft, "draft");
  } else if (stage === "draft" && imported && !enabled &&
      field?.value === draft && field === document.activeElement) {
    press(13, "blocked");
  } else if (stage === "blocked" && imported && !enabled && field?.value === draft) {
    click(find("new-channel"), "name");
  } else if (stage === "name") {
    type(find("channel-name")?.querySelector("input"), "studio", "create");
  } else if (stage === "create" && find("channel-name")?.querySelector("input")?.value === "studio") {
    press(13, "studio");
  } else if (stage === "studio" && chat === native && rows?.length === 1 &&
      label(find(`chat:${native}`)).includes("#studio") && !invite &&
      studio?.contains(find("watch-action:join")) && studio.contains(find("watch-action:dismiss"))) {
    click(find("watch-action:dismiss"), "dismissed");
  } else if (stage === "dismissed" && chat === native && studio?.contains(find("watch-action:reopen")) &&
      !find("watch-action:join")) {
    type(field, post, "attach");
  } else if (stage === "attach" && chat === native && field?.value === post) {
    click(find(`attach:${native}`), "audience");
  } else if (stage === "audience" && find("file-offer-path") &&
      label(find("dialog")).includes("Sharing in #studio.") &&
      label(find("dialog")).includes("Everyone in this network, including future members")) {
    click(find("folders-attach"), "shared");
  } else if (stage === "shared" && find("folder-source-path") && !find("file-offer-path") &&
      label(find("dialog")).includes("everyone in this network, not just this channel")) {
    press(27, "send");
  } else if (stage === "send" && enabled && field?.value === post && field === document.activeElement) {
    press(13, "posted");
  } else if (stage === "posted" && posted && field?.value === "") {
    click(find(`chat:${discord}`), "orchard");
  } else if (stage === "orchard" && imported && field?.value === draft && !enabled &&
      label(find(`chat:${discord}`)).includes("#orchard")) {
    click(find(`chat:${native}`), "home");
  } else if (stage === "home" && posted && field?.value === "") {
    trips++;
    stage = "explore";
  } else if (stage === "sidebar") {
    // A popup can still own the keyboard while a previous layer closes.
    // As in the paired walk, dismiss layers within the same step budget.
    const entry = find(`chat:${discord}`);
    if (entry) click(entry, "return");
    else press(27, "sidebar");
  } else if (stage === "return" && imported && !enabled && field?.value === draft &&
      label(find(`chat:${discord}`)).includes("#orchard")) {
    click(find(`chat:${destination}`), "write");
  } else if (stage === "write" && chat === destination && field === document.activeElement) {
    // A random draft may have survived a switch away and back. Submit it
    // through the same editor before testing the next two-way exchange.
    if (enabled && field?.value.startsWith(`Walk ${tag}`)) {
      armed = { chat, text: field.value };
      press(13, "write");
    } else {
      type(field, ping, "enter");
    }
  } else if (stage === "enter" && chat === destination && enabled &&
      field === document.activeElement && field?.value === ping) {
    press(13, "receive");
  } else if (stage === "receive" && chat === destination && field?.value === "" &&
      field === document.activeElement && visibleOnce(ping) && visibleOnce(pong) &&
      visibleOnce(`Follow-up ${trips}x`)) {
    trips++;
    stage = "explore";
  }
  return {
    choices, next, stage, trips, waited, cycle: sinceTrip(trips), sending, narrow,
    missingAttribution, actionsOnCard: [invite, download, cancel].every(e => !e || card?.contains(e)) &&
      (!studio || reprise?.contains(studio)),
    photoOnCard: [show, hide, image].every(e => !e || photoCard?.contains(e)),
    chat, editors: editors.length, text: field?.value,
    send: label(send), rows: Array.from(rows ?? [], label), dialog: label(find("dialog")),
    voice: label(find("voice-status")),
  };
});

export const oneComposer = always(() => probe.current.editors <= 1);
export const wrapsUnderNick = always(() => {
  const box = probe.current.narrow;
  return !box || box.row > 370 || box.indent <= box.row * .30;
});
export const filmActionsStayOnTheirCard = always(() => probe.current.actionsOnCard);
export const imageStaysOnItsCard = always(() => probe.current.photoOnCard);
export const everyMessageHasAttribution = always(() =>
  probe.current.missingAttribution.length === 0);
export const groupsDevicesByMember = eventually(() =>
  !["open", "members"].includes(probe.current.stage));
export const createsAndPosts = eventually(() => probe.current.trips > 0);
export const staysResponsive = always(() => {
  const { stage, waited } = probe.current;
  return stage === "explore" || waited <= (stage === "open" ? startupLimit : stepLimit);
});
export const enterSendsOnceToShownChat = always(() =>
  (probe.current.sending?.observations ?? 0) <= stepLimit);
// Count the entire cycle as well: changing stages is not a substitute for
// finishing an exchange, including the separate incoming row.
export const canStillSendAndReceive = always(() =>
  !probe.current.trips || probe.current.cycle <= exploreSteps + 6 * stepLimit);
export const exercisesBothChannels = eventually(() => probe.current.trips >= 3);
export const interact = actions(() => {
  const { choices, next } = probe.current;
  return choices.length ? choices : [next];
});
