export type ProviderName = "google" | "microsoft" | "caldav";
export type OAuthName = Exclude<ProviderName, "caldav">;
export type Transport = (
  url: string | URL,
  init?: RequestInit,
) => Promise<Response>;

export interface Calendar {
  id: string;
  name: string;
  writable: boolean;
}

export interface Draft {
  title: string;
  location: string;
  allDay: boolean;
  start: string;
  end: string;
}

export interface Event extends Draft {
  id: string;
  version: string | null;
  readOnly: string | null;
}

export interface Range {
  start: string;
  end: string;
  startDate: string;
  endDate: string;
}

export interface Listing {
  items: Event[];
  warnings: string[];
}

export interface Adapter {
  calendars(): Promise<{ items: Calendar[]; warnings: string[] }>;
  list(calendar: string, range: Range): Promise<Listing>;
  get(calendar: string, event: string): Promise<Event>;
  create(calendar: string, draft: Draft, key: string): Promise<void>;
  update(
    calendar: string,
    event: string,
    version: string,
    draft: Draft,
  ): Promise<void>;
  remove(calendar: string, event: string, version: string): Promise<void>;
}

export class CalendarError extends Error {
  constructor(public status: number, public code: string, message: string) {
    super(message);
  }
}

export function invalid(message: string): never {
  throw new CalendarError(400, "invalid_request", message);
}

export function conflict(): never {
  throw new CalendarError(
    409,
    "conflict",
    "This event changed on the calendar. Refresh it before trying again.",
  );
}

export function upstream(
  message = "The calendar provider did not return a usable response.",
): never {
  throw new CalendarError(502, "provider_error", message);
}

export function failure(error: unknown): CalendarError {
  return error instanceof CalendarError ? error : new CalendarError(
    500,
    "internal_error",
    "The calendar service could not complete the request.",
  );
}

export function requireEditable(event: Event, version: string): void {
  if (!event.version || event.version !== version) conflict();
  if (event.readOnly) throw new CalendarError(403, "read_only", event.readOnly);
}

export function etag(value: unknown): string | null {
  return typeof value === "string" &&
      /^(?:W\/)?"[\x21\x23-\x7e]{1,768}"$/.test(value)
    ? value
    : null;
}

export function record(value: unknown): Record<string, unknown> {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    invalid("Expected an object.");
  }
  return value as Record<string, unknown>;
}

// deno-lint-ignore no-control-regex
const controls = /[\u0000-\u001f\u007f]/;
export const hasControls = (input: string) => controls.test(input);

export function string(
  value: unknown,
  max: number,
  label: string,
  empty = false,
): string {
  if (
    typeof value !== "string" || (!empty && !value.trim()) ||
    value.length > max || hasControls(value)
  ) {
    invalid(`Invalid ${label}.`);
  }
  return value;
}

export function uuid(value: unknown): string {
  const id = string(value, 36, "identifier").toLowerCase();
  if (!/^[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}$/.test(id)) {
    invalid("Invalid identifier.");
  }
  return id;
}

export function pathPart(value: string): string {
  if (value === "." || value === ".." || !value) {
    invalid("Invalid provider identifier.");
  }
  return encodeURIComponent(value);
}

export function dateOnly(value: string): boolean {
  return /^\d{4}-\d{2}-\d{2}$/.test(value) &&
    Number.isFinite(Date.parse(value)) &&
    new Date(value).toISOString().slice(0, 10) === value;
}

export function instant(value: string): boolean {
  return /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d{3})?Z$/.test(value) &&
    dateOnly(value.slice(0, 10)) && Number.isFinite(Date.parse(value)) &&
    new Date(value).toISOString() ===
      (value.length === 20 ? value.replace("Z", ".000Z") : value);
}

export function parseDraft(input: unknown): Draft {
  const data = record(input);
  const title = string(data.title, 255, "title").trim();
  const location = string(data.location ?? "", 500, "location", true);
  const start = string(data.start, 30, "start");
  const end = string(data.end, 30, "end");
  const allDay = data.allDay;
  if (typeof allDay !== "boolean") invalid("Select an event type.");
  const valid = allDay ? dateOnly : instant;
  if (!valid(start) || !valid(end) || Date.parse(end) <= Date.parse(start)) {
    invalid("End must be after start. All-day end dates are exclusive.");
  }
  return { title, location, start, end, allDay };
}

export function parseRange(input: unknown): Range {
  const data = record(input);
  const { start, end, startDate, endDate } = data;
  if (
    typeof start !== "string" || typeof end !== "string" || !instant(start) ||
    !instant(end) ||
    typeof startDate !== "string" || typeof endDate !== "string" ||
    !dateOnly(startDate) ||
    !dateOnly(endDate) || Date.parse(end) <= Date.parse(start) ||
    Date.parse(end) - Date.parse(start) > 93 * 86_400_000 ||
    Date.parse(endDate) <= Date.parse(startDate) ||
    Date.parse(endDate) - Date.parse(startDate) > 92 * 86_400_000 ||
    Math.abs(Date.parse(startDate) - Date.parse(start)) >= 86_400_000 ||
    Math.abs(Date.parse(endDate) - Date.parse(end)) >= 86_400_000
  ) {
    invalid("Use a calendar interval of at most 92 days.");
  }
  return { start, end, startDate, endDate };
}

export function overlaps(event: Draft, range: Range): boolean {
  const low = Date.parse(event.allDay ? range.startDate : range.start);
  const high = Date.parse(event.allDay ? range.endDate : range.end);
  const start = Date.parse(event.start);
  const end = Date.parse(event.end);
  return start < high && (end > low || (start === end && start >= low));
}

export function changedTimes(old: Event, draft: Draft): boolean {
  return old.allDay !== draft.allDay ||
    Date.parse(old.start) !== Date.parse(draft.start) ||
    Date.parse(old.end) !== Date.parse(draft.end);
}

export function readOnly(
  version: string | null,
  recurring: boolean,
  managed: boolean,
): string | null {
  if (recurring) return "Edit recurring events in the provider’s calendar.";
  if (managed) {
    return "Edit meetings and provider-managed events in the provider’s calendar.";
  }
  return version
    ? null
    : "The provider did not supply a version for safe editing.";
}

export async function boundedText(
  response: Response,
  max = 4_000_000,
): Promise<string> {
  if (!response.body) return "";
  const reader = response.body.getReader();
  const decoder = new TextDecoder();
  let length = 0;
  let value = "";
  try {
    while (true) {
      const { done, value: chunk } = await reader.read();
      if (done) return value + decoder.decode();
      length += chunk.byteLength;
      if (length > max) {
        throw new CalendarError(
          413,
          "too_large",
          "The calendar response or request is too large.",
        );
      }
      value += decoder.decode(chunk, { stream: true });
    }
  } finally {
    await reader.cancel().catch(() => undefined);
    reader.releaseLock();
  }
}

export async function request(
  url: string | URL,
  init: RequestInit,
  send: Transport = fetch,
): Promise<Response> {
  try {
    return await send(url, {
      ...init,
      redirect: "manual",
      signal: AbortSignal.timeout(10_000),
    });
  } catch {
    return upstream("The calendar provider did not respond. Try again.");
  }
}

export function checkResponse(response: Response): void {
  if (response.ok) return;
  if (response.status === 401) {
    throw new CalendarError(
      403,
      "reconnect",
      "Reconnect this calendar account.",
    );
  }
  if (response.status === 403) {
    throw new CalendarError(
      403,
      "provider_permission",
      "The provider did not grant access to this calendar.",
    );
  }
  if (response.status === 404 || response.status === 410) {
    throw new CalendarError(
      404,
      "not_found",
      "This calendar or event no longer exists.",
    );
  }
  if (response.status === 409 || response.status === 412) conflict();
  if (response.status === 429) {
    throw new CalendarError(
      503,
      "provider_busy",
      "The calendar provider is busy. Try again shortly.",
    );
  }
  upstream();
}

export async function json<T>(response: Response): Promise<T> {
  checkResponse(response);
  try {
    return JSON.parse(await boundedText(response)) as T;
  } catch (error) {
    if (error instanceof CalendarError) throw error;
    return upstream();
  }
}
