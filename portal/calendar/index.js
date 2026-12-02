import { connectionAvailability, mountAuthorization } from "../provider.js";
import { addDays, asLocalDate, displayDay, displayTimes, inputInstant, localDate, localInput, rangeFor, zone } from "./dates.js";
import { calendarStyle } from "./style.js";
import { mountProposalReview } from "./review.js";
import { button, element, requestId, status, tell } from "./ui.js";

const providerName = { google: "Google Calendar", microsoft: "Microsoft Calendar", caldav: "CalDAV" };

function option(label, value = "") {
  return element("option", { value }, label);
}

function field(title, control) {
  return element("label", {}, title, control);
}

async function invoke(supabase, action, fields = {}) {
  const { data, error } = await supabase.functions.invoke("calendar-api", { body: { action, ...fields } });
  if (!error) return data;
  let details;
  try {
    details = await error.context?.json();
  } catch {
    // Network and gateway responses can have no JSON body.
  }
  throw Object.assign(new Error(details?.message ?? "The calendar service is unavailable. Try again."), {
    code: details?.code,
  });
}

function mountConnections(parent, api, onChange, alive) {
  const root = element("details", { class: "nc-accounts" }, element("summary", {}, "Calendar connections"));
  const connectionStatus = status();
  const picker = element("select", { "aria-label": "Calendar provider" },
    option(providerName.google, "google"), option(providerName.microsoft, "microsoft"), option("CalDAV (iCloud, Nextcloud, and others)", "caldav"));
  const pickerLabel = field("Add an account", picker);
  const chooseForm = element("div", {});
  const disconnectPanel = element("div", {});
  const available = { google: "loading", microsoft: "loading" };
  let generation = 0;

  function showForm() {
    generation++;
    const current = generation;
    chooseForm.replaceChildren();
    tell(connectionStatus, "");
    if (picker.value !== "caldav") {
      const provider = picker.value;
      mountAuthorization(chooseForm, {
        api, provider, label: providerName[provider], resource: "calendar", available: available[provider], connectionStatus,
        alive: () => alive() && current === generation, restart: showForm,
        connected: async ({ account }) => {
          showForm();
          tell(connectionStatus, `Connected to ${account.label}.`);
          await onChange(account.id);
        },
      });
      return;
    }
    const url = element("input", { type: "url", required: "", placeholder: "https://", autocomplete: "off", maxlength: "2048" });
    const username = element("input", { required: "", autocomplete: "off", maxlength: "512" });
    const password = element("input", { type: "password", required: "", autocomplete: "new-password", maxlength: "1024" });
    const submit = element("button", { type: "submit", class: "primary" }, "Connect CalDAV");
    const form = element("form", {}, field("Final CalDAV server, calendar-home, or calendar URL", url),
      field("Username", username), field("App password", password), element("div", {}, submit));
    form.addEventListener("submit", async (event) => {
      event.preventDefault();
      submit.disabled = true;
      tell(connectionStatus, "");
      try {
        const { account } = await api("caldav.connect", { url: url.value.trim(), username: username.value.trim(), password: password.value });
        if (!alive() || current !== generation) return;
        form.reset();
        tell(connectionStatus, `Connected to ${account.label}.`);
        await onChange(account.id);
      } catch (error) {
        if (alive() && current === generation) tell(connectionStatus, error.message);
      } finally {
        password.value = "";
        submit.disabled = false;
      }
    });
    chooseForm.append(form);
  }

  function setAvailability(flags) {
    const previous = available[picker.value];
    for (const entry of picker.options) {
      if (entry.value === "caldav") continue;
      const state = connectionAvailability(flags, entry.value);
      available[entry.value] = state;
      entry.textContent = providerName[entry.value] + (state === false ? " (unavailable)" : "");
    }
    if (previous !== available[picker.value]) showForm();
  }

  function accountChanged(account) {
    disconnectPanel.replaceChildren();
    if (!account) return;
    disconnectPanel.append(button("Disconnect selected account", () => {
      const cancel = button("Keep account", () => accountChanged(account));
      const confirm = button("Disconnect account", async () => {
        confirm.disabled = cancel.disabled = true;
        try {
          await api("accounts.disconnect", { accountId: account.id });
          if (alive()) {
            tell(connectionStatus, "Calendar account disconnected.");
            await onChange();
          }
        } catch (error) {
          if (alive()) tell(connectionStatus, error.message);
        } finally {
          confirm.disabled = cancel.disabled = false;
        }
      }, { class: "nc-danger" });
      disconnectPanel.replaceChildren(element("p", {}, `Disconnect ${account.label} on all your devices?`),
        element("div", { class: "nc-tools" }, confirm, cancel));
      confirm.focus();
    }));
  }

  picker.addEventListener("change", showForm);
  root.append(pickerLabel, chooseForm, disconnectPanel, connectionStatus);
  parent.append(root);
  showForm();
  return { root, accountChanged, setAvailability };
}

function mountEditor(parent, api, onChange, alive) {
  const dialog = element("dialog", { "aria-label": "Calendar event" });
  parent.append(dialog);
  let busy = false;
  dialog.addEventListener("cancel", (event) => { if (busy) event.preventDefault(); });
  const close = () => {
    if (dialog.open && dialog.close) dialog.close();
    else dialog.removeAttribute("open");
  };
  return function open(target, event, date, writable) {
    if (dialog.open) return;
    const heading = element("h3", {}, event ? event.title || "Untitled event" : "New event");
    const closeButton = button("Close", close);
    const reason = event?.readOnly || (!writable ? "This calendar is read-only." : "");
    const show = () => {
      if (dialog.showModal) dialog.showModal();
      else dialog.setAttribute("open", "");
    };
    dialog.replaceChildren(heading);
    if (event && reason) {
      dialog.append(element("p", {}, displayTimes(event)),
        ...(event.location ? [element("p", {}, event.location)] : []),
        element("p", {}, reason), closeButton);
      show();
      return;
    }

    const title = element("input", { required: "", maxlength: "255" });
    const location = element("input", { maxlength: "500" });
    const allDay = element("input", { type: "checkbox" });
    const from = element("input", { required: "", step: "1" });
    const to = element("input", { required: "", step: "1" });
    const hint = element("small");
    const editorStatus = status();
    const save = element("button", { type: "submit", class: "primary" }, "Save event");
    const remove = button("Delete event", askDelete, { class: "nc-danger" });
    const deleteConfirmation = element("div", { hidden: "" });
    const controls = [title, location, allDay, from, to, save, remove, closeButton];
    const layout = element("div", { class: "nc-inputs" }, field("Starts", from), field("Ends", to));
    const actions = element("div", { class: "nc-tools" }, save, ...(event ? [remove] : []), closeButton);
    const form = element("form", {}, field("Title", title), field("Location", location),
      element("label", { class: "nc-label-check" }, allDay, "All day"), layout, hint, actions, deleteConfirmation, editorStatus);
    title.value = event?.title ?? "";
    location.value = event?.location ?? "";
    allDay.checked = Boolean(event?.allDay);

    function setTimes(start, end) {
      const type = allDay.checked ? "date" : "datetime-local";
      from.type = to.type = type;
      from.value = start;
      to.value = end;
      hint.textContent = allDay.checked ? "The end date is exclusive." :
        `Times use ${zone}. During a repeated hour, a new time uses the earlier offset.`;
    }

    const initialDay = event ? (event.allDay ? event.start : localDate(new Date(event.start))) : date;
    setTimes(event ? (event.allDay ? event.start : localInput(event.start)) : `${initialDay}T09:00`,
      event ? (event.allDay ? event.end : localInput(event.end)) : `${initialDay}T10:00`);
    const originalFrom = from.value;
    const originalTo = to.value;
    let lastCreate;

    allDay.addEventListener("change", () => {
      const day = from.value.slice(0, 10) || initialDay;
      if (allDay.checked) setTimes(day, addDays(day, 1));
      else setTimes(`${day}T09:00`, `${day}T10:00`);
    });

    function askDelete() {
      const cancel = button("Keep event", () => {
        deleteConfirmation.hidden = true;
        remove.focus();
      });
      const confirm = button("Delete", () => mutate("events.delete", {
        eventId: event.id, version: event.version,
      }, [confirm, cancel]), { class: "nc-danger" });
      deleteConfirmation.replaceChildren(element("p", {}, "Delete this event from the provider’s calendar?"),
        element("div", { class: "nc-tools" }, confirm, cancel));
      deleteConfirmation.hidden = false;
      confirm.focus();
    }

    async function mutate(action, args, extra = []) {
      if (busy) return;
      busy = true;
      const inputs = controls.concat(extra);
      inputs.forEach((input) => { input.disabled = true; });
      tell(editorStatus, "");
      try {
        await api(action, { ...target, ...args });
        if (!alive()) return;
        close();
        await onChange(action === "events.delete" ? "Event deleted." : "Event saved.");
      } catch (error) {
        if (alive()) tell(editorStatus, error.message);
      } finally {
        busy = false;
        inputs.forEach((input) => { input.disabled = false; });
      }
    }

    form.addEventListener("submit", (submission) => {
      submission.preventDefault();
      try {
        const originalType = Boolean(event?.allDay) === allDay.checked;
        const time = (fieldValue, original, originalValue) => {
          if (event && originalType && fieldValue === original) return originalValue;
          return allDay.checked ? fieldValue : inputInstant(fieldValue);
        };
        const draft = { title: title.value.trim(), location: location.value, allDay: allDay.checked,
          start: time(from.value, originalFrom, event?.start), end: time(to.value, originalTo, event?.end) };
        if (!draft.title) throw new Error("Enter an event title.");
        if (Date.parse(draft.end) <= Date.parse(draft.start)) throw new Error("End must be after start.");
        if (event) void mutate("events.update", { event: draft, eventId: event.id, version: event.version });
        else {
          const fingerprint = JSON.stringify(draft);
          if (lastCreate?.fingerprint !== fingerprint) lastCreate = { fingerprint, key: requestId() };
          void mutate("events.create", { event: draft, requestId: lastCreate.key });
        }
      } catch (error) {
        tell(editorStatus, error.message);
      }
    });
    dialog.append(form);
    show();
  };
}

/** Mount the shared calendar inside an authenticated portal. Returns an unmount function. */
export function mountCalendar(root, supabase) {
  let mounted = true;
  let accountGeneration = 0;
  let calendarGeneration = 0;
  let eventGeneration = 0;
  let refreshing = false;
  let activeDate = localDate();
  let accounts = [];
  let calendars = [];
  let previousCalendar = "";
  let calendarWarnings = [];
  let selectionAccount;
  let lastSelection = "";
  const selectionListeners = new Set();

  const api = (action, data) => invoke(supabase, action, data);
  const section = element("section", { class: "nc-calendar", "aria-label": "Calendar" },
    element("style", {}, calendarStyle), element("h2", {}, "Calendar"));
  const account = element("select", { "aria-label": "Account" });
  const calendar = element("select", { "aria-label": "Calendar" });
  const date = element("input", { type: "date", "aria-label": "First day", min: "1900-01-01", max: "2099-12-01" });
  date.value = activeDate;
  const previous = button("Previous 14 days", () => changeDate(addDays(activeDate, -14)));
  const next = button("Next 14 days", () => changeDate(addDays(activeDate, 14)));
  const today = button("Today", () => changeDate(localDate()));
  const refresh = button("Refresh", () => reload());
  const create = button("New event", () => openEditor(target(), null, activeDate, true), { class: "primary" });
  const selects = element("div", { class: "nc-inputs" }, field("Account", account), field("Calendar", calendar));
  const tools = element("div", { class: "nc-tools" }, today, previous, next, refresh, create);
  const eventStatus = status();
  const warnings = element("ul", { class: "nc-warnings", hidden: "" });
  const agenda = element("div", { "aria-label": "Events" });
  const intervalLabel = element("p");
  section.append(selects, field("First day", date), tools, intervalLabel, eventStatus, warnings, agenda);
  const connections = mountConnections(section, api, reload, () => mounted);
  const openEditor = mountEditor(section, api, async (message) => {
    tell(eventStatus, message);
    await loadEvents(false);
  }, () => mounted);
  const review = mountProposalReview(section, api, getSelection, async () => {
    tell(eventStatus, "Calendar proposal applied.");
    await loadEvents(false);
  });
  root.append(section);

  function getSelection() {
    const selectedAccount = accounts.find((item) => item.id === account.value);
    const selectedCalendar = currentCalendar();
    if (!selectedAccount) return null;
    return Object.freeze({
      accountId: selectedAccount.id,
      accountName: selectedAccount.label,
      provider: selectedAccount.provider,
      calendarId: selectedCalendar?.id ?? null,
      calendarName: selectedCalendar?.name ?? null,
      writable: selectedCalendar?.writable === true,
    });
  }

  function publishSelection() {
    const selection = getSelection();
    const fingerprint = JSON.stringify(selection);
    if (fingerprint === lastSelection) return;
    lastSelection = fingerprint;
    for (const listener of selectionListeners) listener(selection);
  }

  function target() {
    return { accountId: account.value, calendarId: calendar.value };
  }

  function currentCalendar() {
    return calendars.find((item) => item.id === calendar.value);
  }

  function controls() {
    account.disabled = accounts.length === 0;
    calendar.disabled = calendars.length === 0;
    create.disabled = !currentCalendar()?.writable;
    previous.disabled = addDays(activeDate, -14) < date.min;
    next.disabled = addDays(activeDate, 14) > date.max;
    publishSelection();
  }

  function renderWarnings(items = []) {
    const messages = [...new Set([...calendarWarnings, ...items])];
    warnings.replaceChildren(...messages.map((message) => element("li", {}, message)));
    warnings.hidden = messages.length === 0;
  }

  function showEvents(items, range, label) {
    const grouped = new Map();
    for (const event of items) {
      const originalDay = event.allDay ? event.start : localDate(new Date(event.start));
      const day = originalDay < range.startDate ? range.startDate : originalDay;
      if (!grouped.has(day)) grouped.set(day, []);
      grouped.get(day).push(event);
    }
    const sections = [];
    for (const [day, events] of [...grouped].sort(([a], [b]) => a.localeCompare(b))) {
      events.sort((a, b) => Number(b.allDay) - Number(a.allDay) || Date.parse(a.start) - Date.parse(b.start) || a.title.localeCompare(b.title));
      const entries = events.map((event) => {
        const open = button("", () => openEditor(target(), event, day, Boolean(currentCalendar()?.writable)));
        open.append(element("strong", {}, event.title || "Untitled event"),
          element("small", {}, displayTimes(event) + (event.location ? ` · ${event.location}` : "")));
        return element("li", { class: "nc-event" }, open);
      });
      sections.push(element("section", { class: "nc-group" }, element("h3", {}, displayDay(day)), element("ul", { class: "nc-list" }, ...entries)));
    }
    agenda.replaceChildren(...(sections.length ? sections : [element("p", {}, `No events in ${label} for these dates.`)]));
  }

  async function loadEvents(announce = true) {
    const run = ++eventGeneration;
    const selection = target();
    const selected = currentCalendar();
    const range = rangeFor(activeDate);
    intervalLabel.textContent = selected ? `${displayDay(range.startDate)} – ${displayDay(addDays(range.endDate, -1))} · ${zone}` : "";
    controls();
    if (!selected) return;
    refreshing = true;
    if (announce) tell(eventStatus, "Loading events…");
    try {
      const { items, warnings: messages } = await api("events.list", { ...selection, range });
      if (!mounted || run !== eventGeneration) return;
      showEvents(items, range, selected.name);
      renderWarnings(messages);
      if (announce) tell(eventStatus, "");
    } catch (error) {
      if (mounted && run === eventGeneration) tell(eventStatus, error.message);
    } finally {
      if (run === eventGeneration) refreshing = false;
    }
  }

  async function loadCalendars() {
    const run = ++calendarGeneration;
    eventGeneration++;
    refreshing = false;
    const selected = accounts.find((item) => item.id === account.value);
    const priorCalendar = selectionAccount === selected?.id ? previousCalendar : "";
    selectionAccount = selected?.id;
    calendars = [];
    calendarWarnings = [];
    renderWarnings();
    calendar.replaceChildren(option("No calendars"));
    agenda.replaceChildren();
    intervalLabel.textContent = "";
    controls();
    connections.accountChanged(selected);
    if (!selected) {
      tell(eventStatus, "Connect a calendar account to view events.");
      return;
    }
    tell(eventStatus, "Loading calendars…");
    try {
      const { items, warnings: messages } = await api("calendars.list", { accountId: selected.id });
      if (!mounted || run !== calendarGeneration) return;
      calendars = items;
      calendarWarnings = messages;
      renderWarnings();
      if (!items.length) {
        tell(eventStatus, "This account has no event calendars.");
        return;
      }
      calendar.replaceChildren(...items.map((item) => option(item.name + (item.writable ? "" : " (read only)"), item.id)));
      if (items.some((item) => item.id === priorCalendar)) calendar.value = priorCalendar;
      previousCalendar = calendar.value;
      await loadEvents();
    } catch (error) {
      if (mounted && run === calendarGeneration) tell(eventStatus, error.message);
    }
  }

  async function reload(preferred) {
    const run = ++accountGeneration;
    const current = preferred || account.value;
    try {
      const { items, oauthAvailable } = await api("accounts.list");
      if (!mounted || run !== accountGeneration) return;
      connections.setAvailability(oauthAvailable);
      accounts = items;
      account.replaceChildren(...(items.length
        ? items.map((item) => option(`${item.label} · ${providerName[item.provider]}`, item.id))
        : [option("No connected accounts")]));
      if (items.some((item) => item.id === current)) account.value = current;
      if (!items.length) connections.root.open = true;
      await loadCalendars();
    } catch (error) {
      if (mounted && run === accountGeneration) {
        connections.setAvailability(null);
        tell(eventStatus, error.message);
      }
    }
  }

  function changeDate(value) {
    if (!value || value < date.min || value > date.max || !Number.isFinite(asLocalDate(value).getTime())) return;
    activeDate = value;
    date.value = value;
    agenda.replaceChildren();
    renderWarnings();
    void loadEvents();
  }

  account.addEventListener("change", loadCalendars);
  calendar.addEventListener("change", () => {
    previousCalendar = calendar.value;
    agenda.replaceChildren();
    renderWarnings();
    void loadEvents();
  });
  date.addEventListener("change", () => changeDate(date.value));
  const updateWhenVisible = () => {
    if (document.visibilityState === "visible" && !refreshing && currentCalendar()) void loadEvents(false);
  };
  document.addEventListener("visibilitychange", updateWhenVisible);
  const timer = window.setInterval(updateWhenVisible, 60_000);
  controls();
  tell(eventStatus, "Loading calendar accounts…");
  void reload();
  return Object.assign(() => {
    mounted = false;
    review.dispose();
    selectionListeners.clear();
    window.clearInterval(timer);
    document.removeEventListener("visibilitychange", updateWhenVisible);
    section.remove();
  }, {
    getSelection: () => mounted ? getSelection() : null,
    subscribeSelection(listener) {
      if (!mounted) return () => {};
      selectionListeners.add(listener);
      listener(getSelection());
      return () => selectionListeners.delete(listener);
    },
    reviewProposal: review.open,
  });
}
