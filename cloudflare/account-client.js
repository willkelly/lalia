const byId = id => document.getElementById(id);
const show = id => { byId(id).hidden = false; };
const status = message => { byId("status").textContent = message; };
const query = new URLSearchParams(location.search);
const registrationKey = "lalia.registration";
const controller = new AbortController();
const deviceExpired = "Device request expired. Return to Lalia and try again.";
const incomingLink = () => location.pathname === "/account" && location.hash.startsWith("#ticket=");
const recoveryPath = "/account/recovery";
const isId = value => typeof value === "string" && /^[0-9a-f]{64}$/.test(value);
const isSignature = value => typeof value === "string" && /^[0-9a-f]{128}$/.test(value);

// The callback URL becomes part of the provider flow's stored state. Carry
// only a tab-local handle there, and strip the ticket on first navigation.
function readRegistration(params) {
  const opening = location.pathname === "/register/open";
  if (!opening && location.pathname !== "/account") return {};
  // Also accept links issued before tickets moved to fragments. Reject
  // ambiguous requests rather than picking one of two different devices.
  const legacy = params.getAll("ticket");
  const fragment = location.hash;
  if (opening || legacy.length || incomingLink()) {
    history.replaceState(null, "", "/account");
    sessionStorage.removeItem(registrationKey);
    const incoming = fragment && !legacy.length ? /^#ticket=([0-9a-f]{64})$/.exec(fragment)?.[1]
      : !fragment && legacy.length === 1 ? legacy[0] : null;
    if (!incoming || !/^[0-9a-f]{64}$/.test(incoming)) return { expired: true };
    const value = { ticket: incoming, resume: crypto.randomUUID(), until: Date.now() + 600000 };
    sessionStorage.setItem(registrationKey, JSON.stringify(value));
    history.replaceState(null, "", `/account?resume=${value.resume}`);
    return value;
  }
  const resume = params.get("resume");
  if (!resume) return {};
  const value = JSON.parse(sessionStorage.getItem(registrationKey));
  if (value?.resume === resume && value.until > Date.now()) return value;
  if (value && value.until <= Date.now()) sessionStorage.removeItem(registrationKey);
  history.replaceState(null, "", "/account");
  return { expired: true };
}

function registration(params) {
  try {
    return readRegistration(params);
  } catch {
    return { expired: true };
  }
}
const { ticket, resume, expired, until } = registration(query);
let back = `/account${resume ? `?resume=${resume}` : ""}`;
if (!resume && location.hash === "#devices") back = "/account#devices";

// A fragment navigation can reuse this document, even mid sign-in. Retire
// its requests and controls before starting over with the new opaque handle.
window.addEventListener("hashchange", () => {
  if (location.pathname === "/account/native") {
    controller.abort();
    location.reload();
    return;
  }
  if (!incomingLink()) return;
  controller.abort();
  document.querySelector("main").hidden = true;
  if (registration(new URLSearchParams(location.search)).expired) location.replace("/register/open");
  else location.reload();
});

// Revalidate device handles and Discord sign-in after a history restore.
window.addEventListener("pageshow", event => {
  if (event.persisted && (resume || location.pathname === "/account/native"
      || !byId("recovery").hidden || controller.signal.aborted)) location.reload();
});

// A background tab may defer the deadline, so also check it on lookup and submit.
let expiry;
if (ticket) {
  expiry = setTimeout(() => {
    if (controller.signal.aborted || incomingLink()) return;
    forgetRegistration();
    status(deviceExpired);
  }, until - Date.now());
  window.addEventListener("pagehide", () => clearTimeout(expiry));
}

function forgetRegistration() {
  clearTimeout(expiry);
  try {
    sessionStorage.removeItem(registrationKey);
  } catch {
    // Blocked storage must not prevent signing out.
  }
  if (back !== "/account#devices") back = "/account";
  history.replaceState(null, "", back);
  byId("device").hidden = true;
}

function requireSignIn() {
  byId("review-catch-up").reset();
  byId("changes").disabled = true;
  byId("device-controls").disabled = true;
  if (ticket) byId("reauth").textContent =
    "Changes require a sign-in within the last 10 minutes. Sign out, sign in again, then reopen the device request from Lalia.";
  show("reauth");
}

async function request(path, body, failure, signal = controller.signal) {
  const options = body === undefined ? {} : {
    method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(body),
  };
  const response = await fetch(path, { ...options, signal }).catch(() => {
    if (path === recoveryPath && failure) throw new Error(failure);
    throw new Error("Could not reach Lalia. Check your connection and reload to try again.");
  });
  if (!response.ok) {
    if (response.status === 429) {
      const retry = response.headers.get("Retry-After");
      if (retry === "10") throw new Error("Too many requests. Wait 10 seconds and try again.");
      if (path === "/api/auth/sign-in/username") {
        const advice = retry === "300" ? "try again in five minutes"
          : retry === "86400" ? "try again in a day" : "try again later";
        throw new Error(`Too many password sign-in attempts. Use Discord or a passkey, or ${advice}.`);
      }
    }
    if (response.status === 401 && !byId("manage").hidden) {
      requireSignIn();
      if (path === recoveryPath) throw new Error("Sign out and sign in again with Discord to continue recovery.");
      throw new Error("Sign out and sign in again to continue.");
    }
    const result = await response.json().catch(() => ({}));
    if (response.status === 409 && result.error === "already_linked_to_different_discord") {
      throw new Error("This network account is already linked to a different Discord account. Sign out and use the original Discord account.");
    }
    if (result.error === "sessions_not_revoked" || result.error === "codes_not_cancelled") {
      if (path === "/api/auth/revoke-sessions") byId("manage").hidden = true;
      if (path === "/api/auth/reset-password") byId("new-password").hidden = true;
      if (path === "/account/password") byId("credentials").hidden = true;
      throw new Error(result.message);
    }
    throw new Error(failure || result.message || "Unable to continue. Reload to try again.");
  }
  const result = await response.json().catch(error => {
    if (path === recoveryPath && failure) throw new Error(failure);
    throw error;
  });
  // The URL may already have changed while hashchange is still queued.
  if (controller.signal.aborted || incomingLink()) throw new Error("Opening the new device request…");
  return result;
}

function action(target, run, confirmation) {
  const element = typeof target === "string" ? byId(target) : target;
  const form = element instanceof HTMLFormElement;
  const button = form ? element.querySelector("button") : element;
  element.addEventListener(form ? "submit" : "click", async event => {
    event.preventDefault();
    if (confirmation && !confirm(confirmation)) return;
    button.disabled = true;
    status("Working…");
    try {
      await run(form ? Object.fromEntries(new FormData(element)) : undefined);
    } catch (error) {
      status(error.message);
    } finally {
      button.disabled = false;
    }
  });
}

const cancelCodes = "This cancels all pending device codes.";
const otherSessions = `This signs you out of all other browser sessions. This session stays signed in. ${cancelCodes}`;

function removal(list, label, title, path, body, warning) {
  const item = document.createElement("li");
  const description = document.createElement(list === "endpoints" ? "code" : "span");
  description.textContent = label;
  item.append(description);
  byId(list).append(item);
  if (!title) return;
  const button = document.createElement("button");
  button.textContent = title;
  item.append(button);
  action(button, async () => {
    await request(path, body, `Could not ${title.toLowerCase()}. Reload to check your account and try again.`);
    location.replace(back);
  }, `${title}?\n\n${label}${warning ? `\n\n${warning}` : ""}`);
}

async function loadSessions() {
  try {
    const { sessions, hasMore } = await request("/account/sessions");
    byId("session-status").textContent = hasMore
      ? `Showing only the ${sessions.length} most recent sessions. Sign out of all sessions to include older ones.`
      : sessions.length === 1 && sessions[0].current
        ? "Only this session is active." : "Browser names are estimates. Check the sign-in times.";
    for (const { id, current, browser, createdAt } of sessions) {
      const label = `${browser} · Signed in ${new Date(createdAt).toLocaleString()}`;
      if (current) removal("sessions", `This session · ${label}`);
      else removal("sessions", `${label} · ${id.slice(-8)}`, "Sign out this session", "/account/revoke-session", { id }, cancelCodes);
    }
  } catch {
    byId("session-status").textContent = "Could not load browser sessions. Reload to try again.";
  }
}

function added(date) {
  return date ? ` · Added ${new Date(date).toLocaleDateString()}` : "";
}

async function social(provider, link = false, errorCallbackURL = back) {
  const result = await request(`/api/auth/${link ? "link-social" : "sign-in/social"}`, {
    provider, callbackURL: back, errorCallbackURL, disableRedirect: true,
  });
  location.assign(result.url);
}

async function passkey(register, name) {
  const api = "/api/auth/passkey/";
  const options = await request(`${api}generate-${register ? "register" : "authenticate"}-options`);
  if (!window.PublicKeyCredential?.parseCreationOptionsFromJSON) {
    throw new Error("Use a recent browser with passkey support.");
  }
  const credential = register
    ? await navigator.credentials.create({ publicKey: PublicKeyCredential.parseCreationOptionsFromJSON(options) })
    : await navigator.credentials.get({ publicKey: PublicKeyCredential.parseRequestOptionsFromJSON(options) });
  if (!credential) throw new Error("Passkey request cancelled.");
  await request(`${api}verify-${register ? "registration" : "authentication"}`, {
    response: credential.toJSON(), name,
  });
  location.replace(back);
}

// Only exchange the public fields. The service checks the root signature;
// Lalia checks the challenge and receipt against its independent service pin.
function signedFields(value, fields) {
  return isSignature(value?.signature)
    && Object.keys(value).length === fields.length + 1 && fields.every(field => isId(value[field]));
}

// Only the clipboard formats emitted by Lalia. Round-trip to reject
// duplicate keys too, preserving whitespace inside signed labels.
function publicInput(id, valid, failure) {
  const input = byId(id);
  const text = input.value;
  try {
    const body = JSON.parse(text);
    if (valid(body) && JSON.stringify(body) === text.replace(/"(?:[^"\\]|\\.)*"|\s+/gu,
      token => token.startsWith('"') ? token : "")) return body;
  } catch {
    // Never echo pasted text or the parser's excerpt in an error.
  }
  input.form.reset();
  throw new Error(failure);
}

function publicResult(id, value) {
  const output = byId(id);
  output.value = JSON.stringify(value);
  show(`${id}-result`);
  output.focus();
  output.select();
}

function setupDevices(info) {
  show("devices");
  if (!info.recoveryFresh) {
    show("device-reauth");
    return;
  }
  show("device-controls");
  const list = byId("network-devices");
  const more = byId("more-devices");
  const failure = "Could not check devices. Sign in again with Discord and review the list.";
  const uncertain = "Removal not confirmed. Sign in again with Discord and check the device list.";
  let after = "";
  function placement(section, scope, { tip, placement: { choices, conflict } }) {
    if (!choices.length && !conflict) return;
    const group = document.createElement("fieldset");
    const title = document.createElement("legend");
    title.textContent = "Always-on copies";
    group.append(title, "Prefer these service installations for encrypted message copies. Each host controls its own storage.");
    if (conflict) {
      const warning = document.createElement("p");
      warning.textContent = "Choices disagree. Only shared choices are selected. Save the list to resolve this.";
      group.append(warning);
    }
    const inputs = choices.map(({ device, endpoint, selected }) => {
      if (!isId(device) || !isId(endpoint) || typeof selected !== "boolean") throw new Error(failure);
      const label = document.createElement("label");
      const checkbox = document.createElement("input");
      checkbox.type = "checkbox";
      checkbox.checked = selected;
      const fingerprint = document.createElement("code");
      fingerprint.textContent = endpoint;
      label.append(checkbox, fingerprint);
      group.append(label);
      return { checkbox, device };
    });
    const save = document.createElement("button");
    save.textContent = "Save always-on choices";
    group.append(save);
    section.append(group);
    action(save, async () => {
      const devices = inputs.filter(item => item.checkbox.checked).map(item => item.device).sort();
      if (devices.length > 64) throw new Error("Choose at most 64 installations.");
      byId("device-controls").disabled = true;
      const message = "Choices not confirmed. Sign in again with Discord and check the list.";
      const result = await request(recoveryPath, {
        kind: "placement", ...scope, request: { ...scope, tip, devices },
      }, message);
      if (!isId(result.tip) || result.tip === tip || JSON.stringify(result.devices) !== JSON.stringify(devices)) {
        throw new Error(message);
      }
      await review(section, scope);
      status("Always-on choices saved. Sign in again with Discord before making another change.");
    });
  }
  async function review(section, scope) {
    const view = await request(recoveryPath, { kind: "devices", ...scope }, failure);
    if (scope.network !== view.network || scope.account !== view.account || !isId(view.tip)) throw new Error(failure);
    const rows = document.createElement("ul");
    section.replaceChildren();
    const label = document.createElement("p");
    label.textContent = `Network ${scope.network} · ${view.capabilities ? "Service" : "Account"} ${scope.account}`;
    section.append(label);
    if (view.placement) placement(section, scope, view);
    if (view.replace_account_key) {
      const warning = document.createElement("strong");
      warning.textContent = "Replace your account key with your recovery code. A removed device may still have a copy.";
      section.append(warning);
    }
    if (!view.devices.length) {
      section.append(document.createTextNode(" No active devices."));
      return;
    }
    section.append(rows);
    for (const { device, endpoint, issued_ms, signup, witnesses } of view.devices) {
      const item = document.createElement("li");
      const date = issued_ms == null ? "Addition date unavailable" : `Added ${new Date(issued_ms).toLocaleString()}`;
      const fingerprint = document.createElement("code");
      fingerprint.textContent = endpoint;
      const remove = document.createElement("button");
      remove.textContent = "Remove device";
      item.append(`${signup ? "Original device" : "Device"} · ${date}`, fingerprint, remove);
      rows.append(item);
      const effect = [
        `Remove device ${endpoint} from network ${scope.network}?`,
        `Saved public message positions: ${witnesses}. Reports may be incomplete. Recent messages from this device may disappear.`,
        "Offline peers learn about removal when they reconnect. This cannot erase copies already on the device.",
        ...view.devices.length === 1 ? ["This is your last device. Keep your recovery code to recover history."] : [],
      ].join("\n\n");
      action(remove, async () => {
        const controls = byId("device-controls");
        controls.disabled = true;
        let packet;
        try {
          const { sealRemoval } = await import("./rekey.js");
          const module = await WebAssembly.compileStreaming(fetch("/account/rekey.wasm", { signal: controller.signal }));
          packet = sealRemoval(module, view, device);
        } catch {
          controls.disabled = false;
          throw new Error("Could not prepare the new history key. Try a current browser. Nothing was sent.");
        }
        controller.signal.throwIfAborted();
        const result = await request(recoveryPath, { kind: "revoke_device", ...scope, request: packet }, uncertain);
        if (result.device !== device) throw new Error(uncertain);
        await review(section, scope);
        status("Device removed. Sign in again with Discord before making another change.");
      }, effect);
    }
  }
  async function page() {
    const result = await request(recoveryPath, { kind: "linked_accounts", after }, failure);
    if (!after) list.replaceChildren();
    if (!result.accounts.length && !after) list.textContent = "No linked networks found.";
    for (const scope of result.accounts) {
      const section = document.createElement("div");
      list.append(section);
      try {
        await review(section, scope);
      } catch {
        section.textContent = `Unable to check network ${scope.network}. Reload to try again.`;
      }
    }
    after = result.after;
    more.hidden = !after;
    byId("manage-devices").hidden = true;
    status("");
  }
  action("manage-devices", page);
  action(more, page);
  if (location.hash === "#devices") {
    byId("devices").scrollIntoView();
    byId("manage-devices").click();
  }
}

// Recovery operations share the same fresh Discord login.
async function recoveryRequest(operation, failure, signal) {
  const controls = [byId("signup"), byId("cancellation"), byId("replacement-controls"), byId("catch-up")];
  if (!byId("catch-up-directory-result").hidden) byId("review-catch-up").reset();
  for (const group of controls) group.disabled = true;
  try {
    return await request(recoveryPath, operation, failure, signal);
  } finally {
    for (const group of controls) group.disabled = false;
  }
}

function setupEnrollment({ user, recoveryService }) {
  const receiptFields = ["network", "root", "revision", "service", "link"];
  show("signup");
  byId("signup-owner").textContent = user.discordId;
  const input = byId("signup-request");
  input.addEventListener("input", () => { byId("signup-consent").checked = false; });
  action("get-challenge", async () => {
    const challenge = await recoveryRequest({ kind: "challenge" },
      "Could not get a challenge. Sign out and sign in again with Discord.");
    if (!signedFields(challenge, ["service", "nonce"]) || challenge.service !== recoveryService) {
      throw new Error("Invalid sign-up challenge. Reload and try again.");
    }
    byId("get-challenge").hidden = true;
    status("");
    publicResult("challenge", challenge);
  });
  // A fresh login can retrieve a lost receipt without a new challenge.
  action("enroll", async () => {
    const body = publicInput("signup-request", value =>
      signedFields(value, [...receiptFields, "nonce"]) && value.service === recoveryService
        && value.service !== value.root && value.nonce !== value.link,
      "Paste only the signed sign-up request JSON from your own Lalia for this service.");
    const receipt = await recoveryRequest({ kind: "enroll", body },
      "Could not link recovery. Check your sign-up request and Discord sign-in.");
    if (!signedFields(receipt, receiptFields) || !receiptFields.every(key => receipt[key] === body[key])) {
      throw new Error("Receipt does not match. Retry with the exact original signed request.");
    }
    byId("signup").hidden = true;
    byId("enroll").reset();
    status("Recovery linked.");
    publicResult("receipt", receipt);
  });
}

function exact(value, keys) {
  return value && typeof value === "object" && !Array.isArray(value)
    && Object.keys(value).length === keys.length && keys.every(key => Object.hasOwn(value, key));
}

// All fields in a request or notice row are scalars. JSON key order is
// different in the peer and the Worker.
function sameFields(value, expected) {
  const keys = Object.keys(expected);
  return exact(value, keys) && keys.every(key => value[key] === expected[key]);
}

function replacementTarget(target) {
  const ids = ["network", "account", "authority", "device", "tip", "signer", "root", "replacement", "recipient", "wraps"];
  return exact(target, [...ids, "attempt"]) && ids.every(key => isId(target[key]))
    && target.replacement !== target.authority && Number.isSafeInteger(target.attempt) && target.attempt > 0;
}

const pairedDevice = target => target.root === "0".repeat(64);
const waitDays = target => pairedDevice(target) ? 14 : 7;

function approvalSignatures(value, target) {
  const fields = pairedDevice(target) ? ["device", "replacement"] : ["device", "replacement", "root"];
  return exact(value, fields) && fields.every(key => isSignature(value[key]));
}

function deviceCancellation(value) {
  return exact(value, ["kind", "by", "device", "request", "signature"])
    && value.kind === "cancel" && value.by === "signed_in_device"
    && isId(value.device) && isSignature(value.signature)
    && replacementTarget(value.request);
}

function sameNotice(value, expected) {
  return exact(value, ["row", "signature"]) && value.signature === expected.signature
    && sameFields(value.row, expected.row);
}

function cancelledNotice(value, pending) {
  if (!exact(value, ["row", "signature"]) || !isSignature(value.signature)) return false;
  const { by, changed } = value.row ?? {};
  return (by === "signed_in_device" || by === "old_code")
    && Number.isSafeInteger(changed) && changed >= pending.row.started
    && sameFields(value.row, { ...pending.row, phase: "cancelled", by, changed });
}

function finalizedNotice(value, pending) {
  if (!exact(value, ["row", "signature"]) || !isSignature(value.signature)) return false;
  const changed = value.row?.changed;
  return Number.isSafeInteger(changed) && changed >= pending.row.eligible
    && sameFields(value.row, { ...pending.row, phase: "finalized", changed });
}

function pendingNotice(pending, target) {
  if (!exact(pending, ["row", "signature"]) || !isSignature(pending.signature)) return false;
  const { network, account, authority, device, replacement, attempt } = target;
  const { binding, started, eligible } = pending.row ?? {};
  return isId(binding) && Number.isSafeInteger(started) && started >= 0
    && Number.isSafeInteger(eligible) && eligible === started + waitDays(target) * 86400000
    && sameFields(pending.row, {
      network, account, authority, device, replacement, attempt, binding, started, eligible,
      authorizer: pairedDevice(target) ? "active_paired" : "original_root", phase: "pending", changed: started,
    });
}

// The authenticated status endpoint verifies the signatures. Bind its
// complete evidence to the pasted target, not just the account or attempt
// number. The cancelling device may differ from the initiating device.
function matchesAttempt(result, target, allowFinalized = false) {
  if (!exact(result, ["latest", "evidence"])) return false;
  const { latest, evidence } = result;
  const finalized = allowFinalized && latest?.row?.phase === "finalized";
  const fields = ["request", "begin", "pending"];
  if (finalized) fields.push("finalize", "finalized");
  if (!exact(evidence, fields) || !sameFields(evidence.request, target)
      || !approvalSignatures(evidence.begin, target) || !pendingNotice(evidence.pending, target)) return false;
  if (finalized) return approvalSignatures(evidence.finalize, target)
    && finalizedNotice(evidence.finalized, evidence.pending) && sameNotice(latest, evidence.finalized);
  return sameNotice(latest, evidence.pending) || cancelledNotice(latest, evidence.pending);
}

function readAttempt({ network, account, authority }, signal) {
  return recoveryRequest({ kind: "status", network, account, authority },
    "Could not check this attempt. Sign in again with the linked Discord account and review it again.", signal);
}

function setupCancellation({ user }) {
  show("cancellation");
  byId("cancel-owner").textContent = user.discordId;
  let reviewed;
  function clearReview() {
    reviewed = undefined;
    byId("cancel-review").hidden = true;
    byId("cancel-status-result").hidden = true;
    byId("cancel-status").value = "";
  }
  byId("cancel-request").addEventListener("input", () => {
    if (!byId("cancel-status-result").hidden) status("");
    clearReview();
  });
  action("review-cancellation", async () => {
    clearReview();
    const operation = publicInput("cancel-request", deviceCancellation,
      "Paste only the device-signed cancellation JSON from your own Lalia.");
    const result = await readAttempt(operation.request);
    if (!matchesAttempt(result, operation.request)) {
      throw new Error("No matching pending or cancelled attempt. Check the latest alert in Lalia.");
    }
    if (result.latest.row.phase === "cancelled") {
      status("The service reports this attempt was already cancelled. Confirm in Lalia.");
      publicResult("cancel-status", result);
      return;
    }
    const { row } = result.latest;
    byId("cancel-attempt").textContent = row.attempt;
    byId("cancel-initiator").textContent = row.device;
    byId("cancel-started").textContent = new Date(row.started).toISOString();
    byId("cancel-eligible").textContent = new Date(row.eligible).toISOString();
    byId("cancel-binding").textContent = row.binding;
    byId("cancel-device").textContent = operation.device;
    reviewed = { operation, pending: result.latest };
    show("cancel-review");
    status("");
  });
  action("confirm-cancellation", async () => {
    if (!reviewed) throw new Error("Review the cancellation first.");
    const { operation, pending } = reviewed;
    clearReview();
    const { network, account } = operation.request;
    const retry = "Cancellation not confirmed. Sign out, sign in again with Discord and review the same request.";
    const receipt = await recoveryRequest({ kind: "apply", network, account, operation, proof: null }, retry);
    if (!cancelledNotice(receipt, pending) || receipt.row.by !== operation.by) throw new Error(retry);
    const result = await readAttempt(operation.request);
    if (!matchesAttempt(result, operation.request) || !sameNotice(result.evidence.pending, pending)
        || !sameNotice(result.latest, receipt)) {
      throw new Error("Current status does not confirm this cancellation. Review the latest alert in Lalia.");
    }
    status("The service reports this attempt was cancelled. Confirm in Lalia.");
    publicResult("cancel-status", result);
  });
}

// The peer's full ServiceProof uses byte arrays, not the hexadecimal IDs
// of the operation. Allow only public roster data before any upload. The
// Worker authenticates the signed bytes and reconstructs the directory.
function shape(value, fields) {
  const keys = Object.keys(fields);
  return exact(value, keys) && keys.every(key => fields[key](value[key]));
}

const bytes = value => Array.isArray(value) && value.length <= 1024 * 1024
  && value.every(n => Number.isInteger(n) && n >= 0 && n <= 255);
const wire = value => bytes(value) && value.length > 0;
const byteId = value => value?.length === 32 && bytes(value);
const idList = value => Array.isArray(value) && value.length > 0 && value.every(byteId);
const hexId = value => value.map(n => n.toString(16).padStart(2, "0")).join("");
const deviceFields = { incarnation: byteId, endpoint: byteId, signing_key: byteId, wire };

function accountProof(value) {
  // Interim certificates repeated public recipient keys in the JSON.
  const device = item => shape(item, item?.recipient_key === undefined
    ? deviceFields : { ...deviceFields, recipient_key: byteId });
  return shape(value, {
    root: byteId, record: wire, ...(value?.history_key === undefined ? {} : { history_key: byteId }),
    devices: list => Array.isArray(list) && list.length > 0 && list.length <= 256 && list.every(device),
  });
}

function witnessedHead(value) {
  return shape(value, {
    device: byteId, event: byteId, sequence: n => Number.isSafeInteger(n) && n > 0,
    header: header => exact(header, ["safe"]) && typeof header.safe === "string"
      && header.safe.length <= 65536 - 11 && /^(?:[0-9a-f]{2})+$/.test(header.safe),
  });
}

const encoder = new TextEncoder();
function directoryAction(action, voters) {
  if (!action || typeof action !== "object" || Object.keys(action).length !== 1) return false;
  const [kind] = Object.keys(action);
  const value = action[kind];
  switch (kind) {
    case "Invite": return shape(value, { device: byteId, proof: accountProof });
    case "Device":
    case "DeviceAfter":
      return shape(value, {
        device: byteId, request: item => shape(item, { ...deviceFields, recipient: byteId }),
        ...(kind === "DeviceAfter" ? { admission: byteId } : {}),
      });
    case "Revoke":
      return shape(value, {
        rekey: item => shape(item, {
          parent: byteId, device: byteId, public: byteId, wraps: data => bytes(data) && data.length % 112 === 0,
        }),
        heads: list => Array.isArray(list) && list.every(witnessedHead),
      });
    case "Remove":
      // A later voter can reference a shared header by event ID.
      return shape(value, {
        account: byteId, heads: lists => Array.isArray(lists) && lists.length === voters
          && lists.every(list => Array.isArray(list) && list.every(head => byteId(head) || witnessedHead(head))),
      });
    case "Trust":
    case "WithdrawTrust": return byteId(value);
    case "EnableGeneralFiles":
    case "EnableGeneralNotes":
    case "EnableGeneralCalendar": return shape(value, { conversation: byteId });
    case "Control":
    case "Account": {
      const general = kind === "Control";
      const fields = ["effect", "critical", "feature", "payload"];
      if (general) fields.push("conversation", "scope");
      if (!exact(value, fields) || typeof value.critical !== "boolean"
          || !bytes(value.payload) || value.payload.length > 256 * 1024) return false;
      // A signed extension, including a founder's sharing pause, must
      // not disable recovery for members whose browser predates it.
      const label = text => typeof text === "string" && encoder.encode(text).length <= 64;
      return label(value.feature) && label(value.effect) && (general
        ? byteId(value.conversation) && label(value.scope)
        : !!value.effect && !!value.feature);
    }
    default: return false;
  }
}

// Only uploads include an admission hint and an attempt frontier. On
// catch-up, Lalia checks the signatures and membership against its own pin.
function directoryProof({ network, membership, proof }) {
  const upload = membership !== undefined;
  if (!exact(proof, upload ? ["pin", "directory", "frontier"] : ["pin", "directory"])) return false;
  const { pin, directory, frontier } = proof;
  if (!shape(pin, { network: byteId, genesis: byteId, safe_conversation: byteId, initial_key: byteId })
      || hexId(pin.genesis) !== network || (upload && !idList(frontier))
      || !exact(directory, ["initial", "genesis", "changes"]) || !wire(directory.genesis)
      || !accountProof(directory.initial) || hexId(directory.initial.root) !== hexId(pin.initial_key)
      || !Array.isArray(directory.changes)) return false;
  const known = new Set([network]);
  let admitted = membership === network;
  for (const change of directory.changes) {
    if (!shape(change, {
      id: byteId, issuers: list => idList(list) && list.length <= 3, parents: idList,
      action: value => directoryAction(value, change.issuers.length), wire,
    })) return false;
    const id = hexId(change.id);
    if (known.has(id)) return false;
    known.add(id);
    if (id === membership && change.action.Invite) admitted = true;
  }
  if (upload && (!admitted || JSON.stringify(frontier).length > 512 * 1024
      || !frontier.map(hexId).every((id, i, list) => known.has(id) && (!i || list[i - 1] < id)))) return false;
  return encoder.encode(JSON.stringify({ pin, directory })).length <= 10 * 1024 * 1024;
}

function setupCatchUp({ user }) {
  show("catch-up");
  byId("catch-up-owner").textContent = user.discordId;
  const form = byId("review-catch-up");
  let reviewed;
  function clear() {
    reviewed = undefined;
    byId("catch-up-review").hidden = true;
    byId("catch-up-network").textContent = "";
    byId("catch-up-account").textContent = "";
    byId("catch-up-directory-result").hidden = true;
    byId("catch-up-directory").value = "";
  }
  form.addEventListener("input", clear);
  form.addEventListener("reset", clear);
  window.addEventListener("pagehide", () => form.reset());
  action(form, () => {
    clear();
    reviewed = publicInput("catch-up-scope", value => shape(value, { network: isId, account: isId }),
      "Paste only the network and account JSON from network replacement-scope on your own device.");
    byId("catch-up-network").textContent = reviewed.network;
    byId("catch-up-account").textContent = reviewed.account;
    show("catch-up-review");
    status("");
  });
  action("confirm-catch-up", async () => {
    if (!reviewed) throw new Error("Review the network and account first.");
    const scope = reviewed;
    byId("catch-up-review").hidden = true;
    let proof;
    try {
      proof = await recoveryRequest({ kind: "catch_up", ...scope },
        "Saved directory unavailable. The service may not have a copy yet. Check the IDs and sign in again with the linked Discord account.");
      if (reviewed !== scope) return;
    } finally {
      clear();
    }
    if (!directoryProof({ network: scope.network, proof })) {
      throw new Error("Invalid directory for this network. Check the IDs and review again.");
    }
    status("");
    publicResult("catch-up-directory", proof);
  });
}

function replacementPacket(value) {
  if (!exact(value, ["operation", "network", "account", "membership", "proof"])) return false;
  const { operation, network, account, membership } = value;
  return exact(operation, ["kind", "request", "signatures"])
    && (operation.kind === "begin" || operation.kind === "finalize") && replacementTarget(operation.request)
    && operation.request.network === network && operation.request.account === account && isId(membership)
    && approvalSignatures(operation.signatures, operation.request) && directoryProof(value);
}

// Only a fresh, single-use continuation from this upload may advance it.
// Neither the operation nor the token belongs in the URL or browser storage.
async function advanceDirectory({ network, account, membership, proof }, signal) {
  const used = new Set();
  const failure = "Directory check incomplete. Check for missing changes before trying again.";
  // Same upper bound as the peer: 12 MiB of distinct 32-byte checks
  // in steps of 256, followed by a final verdict.
  while (used.size <= 1536) {
    status(`Checking directory · step ${used.size + 1}…`);
    const result = await recoveryRequest({ kind: "advance", network, account, membership, proof }, failure, signal);
    signal.throwIfAborted();
    if (result === true) return;
    if (!exact(result, ["resume"]) || typeof result.resume !== "string"
        || !/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/.test(result.resume)
        || used.has(result.resume)) throw new Error(failure);
    used.add(result.resume);
    proof = result;
  }
  throw new Error(failure);
}

function canBegin(result, target) {
  if (target.attempt === 1) return sameFields(result, { latest: null, evidence: null });
  const prior = result?.evidence?.request;
  return replacementTarget(prior) && prior.network === target.network && prior.account === target.account
    && prior.authority === target.authority && prior.attempt === target.attempt - 1
    && matchesAttempt(result, prior) && result.latest.row.phase === "cancelled";
}

function recordedApproval(result, operation) {
  return matchesAttempt(result, operation.request, true)
    && ["pending", "finalized"].includes(result.latest.row.phase)
    && sameFields(result.evidence[operation.kind], operation.signatures);
}

function setupReplacement({ user }) {
  show("replacement");
  byId("replacement-owner").textContent = user.discordId;
  const stop = byId("stop-advance");
  let reviewed, checked, upload;
  function clear() {
    reviewed = checked = undefined;
    byId("replacement-review").hidden = true;
    byId("replacement-confirm").hidden = true;
    byId("advance-help").hidden = true;
    byId("replacement-status-result").hidden = true;
    byId("replacement-status").value = "";
  }
  function display(result) {
    clear();
    const { phase, attempt, eligible } = result.latest.row;
    byId("replacement-outcome").textContent = phase === "pending"
      ? `Attempt ${attempt} is pending. Final approval is possible from ${new Date(eligible).toISOString()} with a new Discord sign-in.`
      : `The service finalized attempt ${attempt}. Install the replacement in Lalia before relying on your new code.`;
    status("");
    publicResult("replacement-status", result);
  }
  byId("replacement-request").addEventListener("input", clear);
  action("review-replacement", () => {
    clear();
    reviewed = publicInput("replacement-request", replacementPacket,
      "Paste only the complete public replacement request from your own Lalia.");
    const { kind, request: target } = reviewed.operation;
    const task = kind === "begin" ? "Start replacement" : "Final approval";
    const role = pairedDevice(target) ? "paired device" : "original root device";
    byId("replacement-summary").textContent =
      `${task} · attempt ${target.attempt} · ${role} · ${waitDays(target)}-day wait. Nothing sent yet.`;
    byId("replacement-network").textContent = target.network;
    byId("replacement-account").textContent = target.account;
    byId("replacement-device").textContent = target.device;
    show("replacement-consent");
    show("replacement-review");
    status("");
  });
  stop.addEventListener("click", () => upload?.abort());
  action("advance-replacement", async () => {
    if (!reviewed) throw new Error("Review the replacement first.");
    const packet = reviewed;
    const { operation } = packet;
    const { request: target, kind } = operation;
    byId("replacement-consent").hidden = true;
    byId("replacement-summary").textContent = `Attempt ${target.attempt} · ${waitDays(target)}-day wait`;
    upload = new AbortController();
    const signal = AbortSignal.any([upload.signal, controller.signal]);
    stop.hidden = false;
    let advanced = false;
    try {
      await advanceDirectory(packet, signal);
      advanced = true;
      status("Checking the current attempt…");
      const result = await readAttempt(target, signal);
      signal.throwIfAborted();
      // A previous submission may have succeeded even if its reply was lost.
      if (recordedApproval(result, operation)) return display(result);
      const begin = kind === "begin";
      if (begin ? !canBegin(result, target)
        : !matchesAttempt(result, target) || result.latest.row.phase !== "pending") {
        throw new Error("This request does not match the current attempt. Check the latest alert in Lalia and review again.");
      }
      // The service enforces eligibility on its own clock. Avoid spending
      // a sign-in early when the browser can already see the wait is not up.
      if (!begin && Date.now() < result.latest.row.eligible) return display(result);
      checked = result;
      byId("replacement-effect").textContent = begin
        ? `Start the ${waitDays(target)}-day wait and notify your other devices? Your existing code stays active during the wait.`
        : `Approve the replacement eligible from ${new Date(result.latest.row.eligible).toISOString()}? A finalized request cannot be cancelled.`;
      byId("apply-replacement").textContent = begin ? "Start replacement wait" : "Confirm final approval";
      show("replacement-confirm");
      status("");
    } catch (error) {
      clear();
      if (upload.signal.aborted) {
        status("Stopped checking. The directory may already have been shared. No approval was sent.");
        return;
      }
      if (!advanced && !byId("changes").disabled) show("advance-help");
      throw error;
    } finally {
      upload = undefined;
      stop.hidden = true;
    }
  });
  action("apply-replacement", async () => {
    if (!checked) throw new Error("Check the current attempt before approving.");
    const { operation, network, account, proof } = reviewed;
    const previous = checked;
    clear();
    const retry = "Approval not confirmed. Sign in again with Discord and review the same request to check its status.";
    const receipt = await recoveryRequest({ kind: "apply", network, account, operation, proof }, retry);
    const begin = operation.kind === "begin";
    if (begin ? !pendingNotice(receipt, operation.request) : !finalizedNotice(receipt, previous.latest)) {
      throw new Error(retry);
    }
    const result = await readAttempt(operation.request);
    if (!recordedApproval(result, operation) || !sameNotice(result.latest, receipt)
        || (!begin && (!sameNotice(result.evidence.pending, previous.latest)
          || !sameFields(result.evidence.begin, previous.evidence.begin)))) throw new Error(retry);
    display(result);
  });
}

function setupRecovery(info) {
  setupDevices(info);
  show("recovery");
  if (info.recoveryFresh === true) {
    show("recovery-links");
    setupEnrollment(info);
    setupCancellation(info);
    setupReplacement(info);
    setupCatchUp(info);
  } else {
    show("recovery-reauth");
  }
  if (location.hash === "#recovery") byId("recovery").scrollIntoView();
}

// The provider sees only a random, tab-local callback handle. Authorize
// only after a sign-in initiated here, never on opening an incoming URL.
async function nativeLogin() {
  const failure = "Could not sign in on this computer. Return to Lalia and try again.";
  const key = "lalia.native";
  const fragment = location.hash.slice(1);
  history.replaceState(null, "", "/account/native");
  if (location.origin !== "https://auth.wilk.dev") throw new Error(failure);
  const saved = sessionStorage.getItem(key);
  sessionStorage.removeItem(key);
  if (fragment && !query.size) {
    const params = new URLSearchParams(fragment);
    const redirect_uri = params.get("redirect_uri");
    const code_challenge = params.get("code_challenge");
    const state = params.get("state");
    const digest = params.get("invitation");
    const selection = params.get("service_account");
    const port = /^http:\/\/127\.0\.0\.1:([1-9][0-9]{3,4})\/lalia$/.exec(redirect_uri)?.[1];
    if (params.size !== (digest === null && selection === null ? 6 : 7) || (digest !== null && !isId(digest))
        || (selection !== null && selection !== "new" && !isId(selection))
        || params.get("client_id") !== "lalia-linux" || params.get("response_type") !== "code"
        || params.get("code_challenge_method") !== "S256" || !port || +port < 1024 || +port > 65535
        || ![state, code_challenge].every(value => /^[a-zA-Z0-9_-]{43}$/.test(value))) throw new Error(failure);
    if (selection) {
      byId("native-heading").textContent = "Set up a Lalia service";
      byId("native-effect").textContent = "Continue only if you started setup on a host you control. This signs in a service, not your personal account.";
    }
    status("");
    show("native");
    action("native-discord", () => {
      const handle = crypto.randomUUID();
      sessionStorage.setItem(key, JSON.stringify({
        handle, redirect_uri, state, code_challenge, digest, selection, expires: Date.now() + 600000,
      }));
      back = `/account/native?resume=${handle}`;
      return social("discord", false, "/account/native");
    });
    return;
  }
  const pending = JSON.parse(saved);
  if (fragment || query.size !== 1 || !pending || pending.handle !== query.get("resume")
      || pending.expires <= Date.now()) throw new Error(failure);
  const { redirect_uri, state, code_challenge, digest, selection } = pending;
  async function finish(consent) {
    if (pending.expires <= Date.now()) throw new Error(failure);
    const { code } = await request(recoveryPath, {
      kind: "native_code", redirect_uri, code_challenge, code_challenge_method: "S256", ...consent,
    }, failure);
    if (!/^[a-zA-Z0-9_-]{43}$/.test(code)) throw new Error(failure);
    const callback = new URL(redirect_uri);
    callback.search = new URLSearchParams({ code, state, iss: location.origin });
    location.replace(callback);
  }
  if (digest == null && selection == null) return finish();
  const { user, recoveryFresh, inviteNetwork: network } = await request("/account/info");
  if (!recoveryFresh || !isId(network) || !user?.discordId) throw new Error(failure);
  const owner = { network, discordId: user.discordId };
  let consent;
  if (selection != null) {
    if (digest != null || (selection !== "new" && !isId(selection))) throw new Error(failure);
    byId("invite-heading").textContent = selection === "new" ? "Register a service?" : "Add a service installation?";
    byId("invite-effect").textContent = selection === "new"
      ? "The host will create a new service account. You must approve its permissions separately with your founder key."
      : `The host will be able to act as service ${selection}. Check this ID against the service you selected.`;
    byId("invite-confirm").textContent = "Confirm service setup";
    consent = { service: { ...owner, service_account: selection } };
  } else {
    if (!isId(digest)) throw new Error(failure);
    consent = { invitation: { ...owner, digest } };
  }
  byId("invite-network").textContent = network;
  byId("invite-name").textContent = user.name;
  byId("invite-owner").textContent = user.discordId;
  status("");
  show("invite");
  action("invite-confirm", () => finish(consent));
  action("invite-cancel", () => {
    byId("invite").hidden = true;
    status(`${selection ? "Service setup" : "Invitation"} cancelled. You can close this tab and return to Lalia.`);
  });
}

async function start() {
  if (location.pathname === "/account/native") return nativeLogin();
  if (location.pathname === "/account/reset") {
    const fragment = location.hash.slice(1);
    history.replaceState(null, "", location.pathname);
    let token;
    try {
      token = decodeURIComponent(fragment);
    } catch {
      throw new Error("Open the full link in your reset email.");
    }
    if (!token) throw new Error("Open the full link in your reset email.");
    status("");
    show("reset");
    action("new-password", async body => {
      await request("/api/auth/reset-password", { ...body, token });
      location.replace("/account?reset=done");
    });
    return;
  }
  const info = await request("/account/info", ticket ? { ticket } : undefined);
  const invalid = ticket && (until <= Date.now() || (info.user && !info.endpoint));
  if (invalid) forgetRegistration();
  status(expired || invalid ? deviceExpired
    : query.has("error") ? "Could not sign in. Check your Discord role or use a linked method."
    : query.has("reset") ? "Password changed. Sign in to continue."
    : "");
  if (!info.user) {
    show("login");
    if (isId(info.recoveryService)) {
      const hint = () => { byId("recovery-login").hidden = location.hash !== "#recovery"; };
      window.addEventListener("hashchange", hint);
      hint();
    }
    action("discord", () => social("discord"));
    if (info.google) show("google");
    action("google", () => social("google"));
    action("passkey", () => passkey(false));
    action("password-login", async body => {
      await request("/api/auth/sign-in/username", body);
      location.replace(back);
    });
    if (info.mail) show("password-recovery");
    action("request-reset", async body => {
      await request("/api/auth/request-password-reset", body);
      status("If that email is eligible, a reset link is on its way.");
    });
    return;
  }
  show("manage");
  if (query.get("password") === "changed") {
    status("Password changed. Other browser sessions have been signed out.");
    history.replaceState(null, "", back);
  }
  if (!info.fresh) requireSignIn();
  byId("name").textContent = info.user.name;
  byId("identity").textContent = `Discord ID: ${info.user.discordId}`;
  if (ticket && !invalid) {
    byId("endpoint").textContent = info.endpoint;
    // Bind only the reviewed ticket to this native POST. The server gives
    // retryable errors their own return link; the old handle is spent.
    const form = byId("device");
    form.addEventListener("submit", event => {
      if (controller.signal.aborted || incomingLink()) {
        event.preventDefault();
        return;
      }
      if (until <= Date.now()) {
        event.preventDefault();
        status(deviceExpired);
      } else {
        form.addEventListener("formdata", event => event.formData.set("ticket", ticket), { once: true });
      }
      forgetRegistration();
    });
    show("device");
  }
  if (isId(info.recoveryService)) setupRecovery(info);
  const count = info.passkeys.length;
  byId("key-count").textContent = count === 1 ? "1 passkey" : `${count} passkeys`;
  for (const { id, name, createdAt } of info.passkeys) {
    removal("keys", `${name || "Unnamed passkey"} · ${id.slice(-8)}${added(createdAt)}`,
      "Delete passkey", "/api/auth/passkey/delete-passkey", { id }, otherSessions);
  }
  action("new-passkey", ({ name }) => passkey(true, name.trim() || undefined));
  if (info.google || info.googleAccounts.length) show("google-links");
  for (const { id, accountId, createdAt } of info.googleAccounts) {
    removal("google-accounts", `Google ID: ${accountId}${added(createdAt)}`,
      "Unlink Google account", "/account/unlink-google", { id }, otherSessions);
  }
  if (info.googleAccounts.length) byId("link-google").textContent = "Link another Google account";
  if (info.google) show("link-google");
  action("link-google", () => social("google", true));
  if (info.user.username) byId("username").textContent = `Username: ${info.user.username}`;
  const enrolled = info.providers.includes("credential");
  if (enrolled || (info.mail && !info.user.email)) {
    byId("recovery-status").textContent = !info.user.email
      ? "Password recovery is paused. Verify a unique email on Discord, then sign in with Discord again."
      : `Recovery email: ${info.user.email}. To update it, verify your new address on Discord and sign in with Discord again.`
        + (info.canReplacePassword ? "" : " To change your password, sign out and sign in with Discord.");
    show("recovery-status");
  }
  if (info.canReplacePassword) {
    const form = byId("credentials");
    form.elements.username.closest("label").remove();
    form.querySelector("button").textContent = "Change password";
    byId("password-effect").textContent =
      "Changing your password invalidates reset links and pending device codes and signs you out of all other browser sessions.";
    show("credentials");
  } else if (info.mail && info.user.email && !enrolled) {
    byId("reset-address").textContent = `Reset links will go to ${info.user.email}.`;
    byId("credentials").elements.username.value = info.user.username || "";
    show("credentials");
  }
  action("credentials", async body => {
    await request("/account/password", info.canReplacePassword ? { ...body, replace: true } : body);
    const next = new URL(back, location.origin);
    if (info.canReplacePassword) next.searchParams.set("password", "changed");
    location.replace(next);
  });
  action("sign-out", async () => {
    forgetRegistration();
    await request("/api/auth/sign-out", {});
    location.reload();
  });
  action("sign-out-all", async () => {
    forgetRegistration();
    await request("/api/auth/revoke-sessions", {}, "Could not sign out of all sessions. Reload and try again.");
    location.reload();
  }, `Sign out of all sessions, including this browser? ${cancelCodes}`);
  loadSessions();
  try {
    const { endpoints, pending = [] } = await request("/account/endpoints");
    if (pending.length) show("pending");
    for (const { endpoint, confirmation, deadline } of pending) {
      removal("codes", `${endpoint} · Expires ${new Date(deadline).toLocaleTimeString()}`,
        "Cancel code", "/account/cancel-code", { endpoint, confirmation });
    }
    byId("endpoint-status").textContent = endpoints.length
      ? "Removing an endpoint does not sign out browser sessions." : "No registered endpoints.";
    for (const endpoint of endpoints) {
      removal("endpoints", endpoint, "Remove endpoint", "/account/remove-endpoint", { endpoint });
    }
  } catch {
    byId("endpoint-status").textContent = "Could not load endpoints. Reload to try again.";
  }
}

start().catch(error => status(error.message));
