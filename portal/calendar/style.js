export const calendarStyle = `
.nc-calendar { --cal-divider: var(--line, #8886); --cal-muted: var(--muted, GrayText); }
.nc-calendar h3, .nc-calendar h4 { margin: 0; }
.nc-calendar summary { cursor: pointer; min-height: 36px; align-content: center; }
.nc-calendar .nc-tools { display: flex; flex-wrap: wrap; gap: .5rem; align-items: center; }
.nc-calendar .nc-inputs { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 12rem), 1fr)); gap: .75rem; margin-block: .75rem; }
.nc-calendar .nc-inputs input, .nc-calendar .nc-inputs select { width: 100%; min-width: 0; }
.nc-calendar .nc-accounts { border-top: 1px solid var(--cal-divider); margin-top: 1.25rem; padding-top: .75rem; }
.nc-calendar form { margin-block: .75rem; }
.nc-calendar form .nc-inputs { margin: 0; }
.nc-calendar .nc-group { margin-block: 1.1rem; }
.nc-calendar .nc-list { margin: .35rem 0 0; padding: 0; list-style: none; }
.nc-calendar .nc-event { margin: 0; border-top: 1px solid var(--cal-divider); }
.nc-calendar .nc-event button { display: grid; text-align: start; width: 100%; border: 0; border-radius: 0; padding: .6rem .5rem; background: transparent; overflow-wrap: anywhere; min-height: 44px; }
.nc-calendar .nc-event button:hover { background: var(--paper, ButtonFace); }
.nc-calendar small { color: var(--cal-muted); }
.nc-calendar .nc-label-check { display: flex; align-items: center; gap: .5rem; }
.nc-calendar .nc-warnings { padding-inline-start: 1.2rem; color: var(--cal-muted); }
.nc-calendar dialog { width: min(94vw, 36rem); max-height: 90vh; overflow: auto; padding: 1.1rem; border: 1px solid var(--cal-divider); border-radius: .75rem; background: var(--card, Canvas); color: inherit; }
.nc-calendar dialog::backdrop { background: #17152277; }
.nc-calendar dialog p { overflow-wrap: anywhere; }
.nc-calendar .nc-proposal-details dl { display: grid; grid-template-columns: minmax(5rem, auto) minmax(0, 1fr); gap: .3rem .75rem; }
.nc-calendar .nc-proposal-details dt { font-weight: 600; }
.nc-calendar .nc-proposal-details dd { margin: 0; overflow-wrap: anywhere; }
.nc-calendar .nc-danger { color: #aa382f; }
@media (prefers-color-scheme: dark) { .nc-calendar .nc-danger { color: #ffaca5; } }
`;
