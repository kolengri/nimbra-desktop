import { button, element, status, tell } from "./calendar/ui.js";

function targetOf(selection) {
  if (!selection?.accountId || !selection.calendarId) return null;
  return { accountId: selection.accountId, calendarId: selection.calendarId };
}

function sameTarget(first, second) {
  return first?.accountId === second?.accountId && first?.calendarId === second?.calendarId;
}

export function createAssistantCalendar(native, userId) {
  const call = (action, fields = {}) => native("assistantCalendar", {
    request: { action, userId, ...fields },
  });
  return function mount(root, calendar) {
    const section = element("details", {}, element("summary", {}, "Assistant calendar access"));
    const feedback = status();
    const actions = element("div", { class: "actions" });
    section.append(feedback, actions);
    root.append(section);

    let active = true;
    let busy = false;
    let state;
    let message = "";
    let selected = targetOf(calendar.getSelection());

    function render() {
      if (!active) return;
      actions.replaceChildren();
      const add = (label, run) => {
        const control = button(label, (event) => {
          if (event.isTrusted && !busy) void execute(run);
        });
        control.disabled = busy;
        actions.append(control);
      };
      add("Check assistant access", refresh);
      let description = "Ask your assistant to request calendar access.";
      if (state?.status === "pending") {
        description = selected ? `Compare pairing code ${state.code}, then approve your selected calendar.` :
          `Pairing code ${state.code}. Select a calendar to continue.`;
        const { code } = state;
        if (selected) add("Approve selected calendar", async () => {
          const result = await call("approve", { code, target: selected });
          await refresh();
          if (result.status === "denied") message = "Access denied.";
        });
        add("Deny pairing", async () => { await call("deny", { code }); await refresh(); });
      }
      if (state?.status === "approved") {
        description = `Access granted to ${state.calendarName} · ${state.accountName}.`;
        if (!state.selected) description += " Select the approved calendar to review its proposals.";
        if (state.proposalId && state.selected && selected) {
          description += " A proposal is ready.";
          const target = selected;
          const proposalId = state.proposalId;
          add("Review proposal", async () => {
            const proposal = await call("review", { target, proposalId });
            if (!active || !sameTarget(target, targetOf(calendar.getSelection()))) {
              throw new Error("The selected calendar changed. Open the proposal again for the intended calendar.");
            }
            const result = await calendar.reviewProposal(proposal, {
              beforeCommit: async () => {
                if (!active || !sameTarget(target, targetOf(calendar.getSelection()))) {
                  throw new Error("The selected calendar changed. Open the proposal again for the intended calendar.");
                }
                await call("checkCommit", { target, proposalId, operation: proposal.action });
              },
            });
            if (!active) return;
            if (result.status === "applied") {
              await call("finish", { target, proposalId });
              await refresh();
              message = "Calendar proposal applied.";
            } else if (result.message) {
              message = result.message;
            } else if (result.status === "rejected") {
              message = "Close the other calendar dialog and check the selected calendar before opening the proposal.";
            }
          });
          add("Discard proposal", async () => { await call("finish", { target, proposalId }); await refresh(); });
        }
        add("Disconnect assistant", async () => { await call("disconnect"); await refresh(); });
      }
      tell(feedback, message || description);
    }

    async function refresh() {
      const target = selected;
      const result = await call("status", { target });
      state = sameTarget(target, selected) ? result : null;
    }

    async function execute(run) {
      busy = true;
      message = "";
      render();
      try {
        await run();
      } catch (error) {
        message = error.message;
      } finally {
        busy = false;
        render();
      }
    }

    const unsubscribe = calendar.subscribeSelection((selection) => {
      const target = targetOf(selection);
      if (sameTarget(target, selected)) return;
      selected = target;
      state = null;
      message = "";
      render();
      if (section.open && !busy) void execute(refresh);
    });
    section.addEventListener("toggle", () => {
      if (section.open && !busy) void execute(refresh);
    });
    render();

    return () => {
      active = false;
      unsubscribe();
      section.remove();
    };
  };
}
