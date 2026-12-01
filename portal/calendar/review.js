import { button, element, requestId, status, tell } from "./ui.js";

const actions = { create: "Create", update: "Update", delete: "Delete" };
const eventId = /^[^\x00-\x1f\x7f]{1,2400}$/;
const version = /^(?:W\/)?"[\x21\x23-\x7e]{1,768}"$/;
const uuid = /^[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}$/i;
const controls = /[\x00-\x1f\x7f]/;

function parseProposal(proposal, provider) {
  const { action, accountId, calendarId } = proposal;
  const target = { accountId, calendarId };
  if (typeof action !== "string" || !Object.hasOwn(actions, action)) throw new Error("Choose a supported calendar action.");
  if (action !== "create") {
    if (typeof proposal.eventId !== "string" || !eventId.test(proposal.eventId) ||
        typeof proposal.version !== "string" || !version.test(proposal.version)) {
      throw new Error("An event ID and its expected version are required.");
    }
    target.eventId = proposal.eventId;
    target.version = proposal.version;
  } else {
    if (proposal.requestId !== undefined && (typeof proposal.requestId !== "string" || !uuid.test(proposal.requestId))) {
      throw new Error("An event creation request ID must be a UUID.");
    }
    target.requestId = proposal.requestId ?? requestId();
  }
  if (action !== "delete") {
    const { title, location, allDay, start, end } = proposal.event ?? {};
    const time = (value) => {
      if (typeof value !== "string" || !(allDay
        ? /^\d{4}-\d{2}-\d{2}$/
        : /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d{3})?Z$/).test(value)) return false;
      const parsed = new Date(value);
      if (!Number.isFinite(parsed.getTime())) return false;
      const normalized = parsed.toISOString();
      if (allDay) return normalized.slice(0, 10) === value;
      if (provider === "caldav" && parsed.getUTCMilliseconds()) return false;
      return normalized === (value.length === 20 ? value.replace("Z", ".000Z") : value);
    };
    if (typeof title !== "string" || !title || title !== title.trim() || title.length > 255 || controls.test(title) ||
        typeof location !== "string" || location.length > 500 || controls.test(location) ||
        typeof allDay !== "boolean" || !time(start) || !time(end) || Date.parse(end) <= Date.parse(start)) {
      throw new Error("Use a complete event with a title and valid start and end times.");
    }
    target.event = { title, location, allDay, start, end };
  }
  return { action, target };
}

function eventDetails(title, event) {
  const fields = [
    ["Title", event.title || "Untitled event"],
    ["Location", event.location || "No location"],
    ["Starts", event.start],
    [event.allDay ? "Ends (exclusive)" : "Ends", event.end],
  ];
  return element("section", { class: "nc-proposal-details" }, element("h4", {}, title),
    element("dl", {}, ...fields.flatMap(([label, value]) => [element("dt", {}, label), element("dd", {}, value)])));
}

export function mountProposalReview(parent, api, getSelection, onApplied) {
  const dialog = element("dialog", { "aria-label": "Review calendar proposal" });
  parent.append(dialog);
  let live = true;
  let pending;
  let applying = false;

  function settle(outcome) {
    const finish = pending;
    pending = undefined;
    finish?.(outcome);
  }

  function close() {
    if (dialog.open && dialog.close) dialog.close();
    else dialog.removeAttribute("open");
    settle({ status: "dismissed" });
  }

  dialog.addEventListener("cancel", (event) => {
    if (applying) event.preventDefault();
    else settle({ status: "dismissed" });
  });

  async function open(proposal, { beforeCommit } = {}) {
    if (!live) return { status: "rejected", code: "unmounted" };
    if (parent.querySelector("dialog[open]")) return { status: "rejected", code: "review_open" };
    const selection = getSelection();
    const matchesSelection = () => {
      const current = getSelection();
      return current?.calendarId && current.writable && current.accountId === selection?.accountId &&
        current.calendarId === selection.calendarId;
    };
    if (!selection?.calendarId || proposal?.accountId !== selection.accountId || proposal?.calendarId !== selection.calendarId) {
      return { status: "rejected", code: "selection_mismatch" };
    }
    if (!selection.writable) return { status: "rejected", code: "read_only" };

    let parsed;
    try {
      parsed = parseProposal(proposal, selection.provider);
    } catch (error) {
      return { status: "rejected", code: "invalid_proposal", message: error.message };
    }
    const { action, target } = parsed;
    const message = status();
    const details = element("div");
    const dismiss = button("Dismiss", close);
    const confirm = button(`Confirm ${action}`, apply, { class: action === "delete" ? "nc-danger" : "primary" });
    confirm.disabled = true;
    dialog.replaceChildren(element("h3", {}, `Review proposed event ${action}`),
      element("p", {}, `${selection.calendarName} · ${selection.accountName}`), details,
      element("div", { class: "nc-tools" }, confirm, dismiss), message);
    const result = new Promise((resolve) => { pending = resolve; });
    const thisReview = pending;
    const openReview = () => live && pending === thisReview && dialog.open;
    if (dialog.showModal) dialog.showModal();
    else dialog.setAttribute("open", "");
    dismiss.focus();

    function fail(code, text) {
      tell(message, text);
      confirm.disabled = true;
      settle({ status: "failed", code, message: text });
    }

    async function apply(event) {
      if (!event.isTrusted || !openReview() || applying || confirm.disabled) return;
      if (!matchesSelection()) {
        fail("selection_mismatch", "The selected calendar changed. Open the proposal again for the intended calendar.");
        return;
      }
      applying = true;
      confirm.disabled = dismiss.disabled = true;
      tell(message, "Applying calendar change…");
      try {
        if (beforeCommit) await beforeCommit();
        if (!openReview()) return;
        if (!matchesSelection()) {
          fail("selection_mismatch", "The selected calendar changed. Open the proposal again for the intended calendar.");
          return;
        }
        await api("events." + action, target);
        if (!openReview()) return;
        settle({ status: "applied" });
        close();
        await onApplied();
      } catch (error) {
        if (openReview()) fail(error.code ?? "provider_error", error.message);
      } finally {
        applying = false;
        dismiss.disabled = false;
      }
    }

    if (target.event) details.append(eventDetails("Proposed event", target.event));
    if (action === "create") {
      confirm.disabled = false;
    } else {
      tell(message, "Checking the event on the provider…");
      void api("events.get", { accountId: target.accountId, calendarId: target.calendarId, eventId: target.eventId })
        .then(({ event }) => {
          if (!openReview()) return;
          if (!matchesSelection() || event.id !== target.eventId || event.version !== target.version) {
            fail("conflict", "This event changed on the calendar. Request a new proposal after refreshing.");
            return;
          }
          if (event.readOnly) {
            fail("read_only", event.readOnly);
            return;
          }
          details.prepend(eventDetails("Current event", event));
          tell(message, "");
          confirm.disabled = false;
        }).catch((error) => { if (openReview()) fail(error.code ?? "provider_error", error.message); });
    }
    return result;
  }

  return {
    open,
    dispose() {
      live = false;
      settle({ status: "rejected", code: "unmounted" });
      close();
    },
  };
}
