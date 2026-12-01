import { button, element, tell } from "./calendar/ui.js";

function pairingProof() {
  return btoa(String.fromCharCode(...crypto.getRandomValues(new Uint8Array(32))))
    .replaceAll("+", "-").replaceAll("/", "_").replace(/=+$/, "");
}

function sameOriginAuthorization(url, provider) {
  const parsed = new URL(url);
  const expected = provider === "google" ? "https://accounts.google.com" : "https://login.microsoftonline.com";
  if (parsed.origin !== expected || parsed.username || parsed.password) throw new Error("Unexpected authorization address.");
  return parsed.href;
}

export function connectionAvailability(flags, provider) {
  if (flags === undefined) return true; // Older services omit oauthAvailable.
  return typeof flags?.[provider] === "boolean" ? flags[provider] : "unknown";
}

export function mountAuthorization(chooseForm, { api, provider, label, resource, available, connectionStatus, alive, restart, connected }) {
  if (available !== true) {
    const account = resource === "mail" ? "mailbox" : "calendar account";
    let message = `Checking whether you can connect ${label}…`;
    if (available === false) message = `Ask your workspace owner to enable ${label} sign-in before linking a new ${account}.`;
    if (available === "unknown") message = `Refresh to check whether you can connect ${label}.`;
    const start = button(`Connect ${label}`, null, { disabled: "" });
    const notice = element("p", { tabindex: "-1" }, message);
    chooseForm.append(start, notice);
    return () => notice.focus();
  }
  if (window.nimbraProviderFlow) {
    const name = provider === "google" ? "Google" : "Microsoft";
    const start = button("Continue with " + name, async () => {
      start.disabled = true;
      tell(connectionStatus, "");
      try {
        await window.nimbraProviderFlow.begin(resource, provider, pairingProof());
      } catch (error) {
        if (alive()) tell(connectionStatus, error.message);
      } finally { start.disabled = false; }
    }, { class: "primary" });
    chooseForm.append(start);
    return () => start.click();
  }
  const start = button(`Prepare ${label} authorization`, async () => {
    start.disabled = true;
    tell(connectionStatus, "");
    const proof = pairingProof();
    try {
      const { url } = await api("oauth.begin", { provider, proof });
      if (!alive()) return;
      const link = sameOriginAuthorization(url, provider);
      const open = button(`Open ${label} authorization`, async () => {
        try {
          if (window.nimbraOpenExternal) await window.nimbraOpenExternal(link);
          else window.open(link, "_blank", "noopener,noreferrer");
        } catch {
          if (alive()) tell(connectionStatus, "The authorization browser could not be opened.");
        }
      });
      const input = element("input", { required: "", autocomplete: "off", spellcheck: "false",
        autocapitalize: "none", maxlength: "43", pattern: "[A-Za-z0-9_\\-]{43}" });
      const submit = element("button", { type: "submit", class: "primary" }, "Confirm connection");
      const again = button("Start again", restart);
      const form = element("form", {}, element("label", {}, "Confirmation code", input),
        element("div", { class: "nc-tools" }, submit, again));
      form.addEventListener("submit", async (event) => {
        event.preventDefault();
        submit.disabled = true;
        input.readOnly = true;
        tell(connectionStatus, "");
        try {
          const result = await api("oauth.finish", { receipt: input.value.trim(), proof });
          if (!alive()) return;
          await connected(result);
        } catch (error) {
          if (alive()) tell(connectionStatus, error.message);
        } finally {
          submit.disabled = false;
          input.readOnly = false;
        }
      });
      chooseForm.replaceChildren(open, element("p", {}, `Authorize ${resource} access in your browser, then paste the confirmation code here.`), form);
      open.focus();
    } catch (error) {
      if (alive()) tell(connectionStatus, error.message);
    } finally {
      start.disabled = false;
    }
  });
  chooseForm.append(start);
  return () => { if (chooseForm.contains(start)) start.click(); };
}
