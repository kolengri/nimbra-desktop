export const zone = Intl.DateTimeFormat().resolvedOptions().timeZone || "device time";
const timeDisplay = new Intl.DateTimeFormat(undefined, { hour: "numeric", minute: "2-digit" });
const dateDisplay = new Intl.DateTimeFormat(undefined, { weekday: "long", month: "short", day: "numeric", year: "numeric" });
const pad = (value) => String(value).padStart(2, "0");

export function localDate(value = new Date()) {
  return `${value.getFullYear()}-${pad(value.getMonth() + 1)}-${pad(value.getDate())}`;
}

export function asLocalDate(value) {
  return new Date(value + "T00:00:00");
}

export function addDays(value, days) {
  const date = asLocalDate(value);
  date.setDate(date.getDate() + days);
  return localDate(date);
}

export function rangeFor(startDate) {
  const endDate = addDays(startDate, 14);
  return { startDate, endDate, start: asLocalDate(startDate).toISOString(), end: asLocalDate(endDate).toISOString() };
}

export function localInput(value) {
  const date = new Date(value);
  return `${localDate(date)}T${pad(date.getHours())}:${pad(date.getMinutes())}:${pad(date.getSeconds())}`;
}

export function inputInstant(value) {
  const time = new Date(value);
  const expanded = value.length === 16 ? value + ":00" : value;
  if (!Number.isFinite(time.getTime()) || localInput(time) !== expanded) {
    throw new Error("That local time does not exist. Choose a different time.");
  }
  return time.toISOString();
}

export function displayDay(date) {
  return dateDisplay.format(asLocalDate(date));
}

export function displayTimes(event) {
  if (event.allDay) {
    const last = addDays(event.end, -1);
    return last <= event.start ? "All day" : `All day through ${displayDay(last)}`;
  }
  const start = new Date(event.start);
  const end = new Date(event.end);
  const prefix = localDate(start) === localDate(end) ? "" : `${displayDay(localDate(end))} at `;
  return `${timeDisplay.format(start)} – ${prefix}${timeDisplay.format(end)}`;
}
