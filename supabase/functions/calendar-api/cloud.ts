import {
  type Adapter,
  type Calendar,
  changedTimes,
  checkResponse,
  conflict,
  dateOnly,
  type Draft,
  etag,
  type Event,
  json,
  type OAuthName,
  overlaps,
  pathPart,
  type Range,
  readOnly,
  request,
  requireEditable,
  type Transport,
  upstream,
} from "./core.ts";
import { digest } from "./secrets.ts";
import cldrZones from "npm:cldr-core@49.0.0/supplemental/windowsZones.json" with {
  type: "json",
};

export const googleBase = "https://www.googleapis.com/calendar/v3/";
export const graphBase = "https://graph.microsoft.com/v1.0/";

interface GoogleTime {
  date?: string;
  dateTime?: string;
  timeZone?: string;
}
interface GoogleEvent {
  id: string;
  etag?: string;
  summary?: string;
  location?: string;
  start: GoogleTime;
  end: GoogleTime;
  status?: string;
  eventType?: string;
  locked?: boolean;
  organizer?: { self?: boolean };
  attendees?: unknown[];
  attendeesOmitted?: boolean;
  recurringEventId?: string;
  recurrence?: string[];
  extendedProperties?: { private?: Record<string, string> };
}

interface GraphTime {
  dateTime: string;
  timeZone: string;
}
interface GraphEvent {
  id: string;
  "@odata.etag"?: string;
  subject?: string;
  location?: { displayName?: string };
  start: GraphTime;
  end: GraphTime;
  originalStartTimeZone?: string;
  originalEndTimeZone?: string;
  isAllDay?: boolean;
  isCancelled?: boolean;
  type?: string;
  seriesMasterId?: string;
  isOrganizer?: boolean;
  isOnlineMeeting?: boolean;
  attendees?: unknown[];
}

function timed(value: string): string {
  const ms = Date.parse(value);
  if (!/(Z|[+-]\d{2}:\d{2})$/i.test(value) || !Number.isFinite(ms)) {
    throw new Error("Missing provider event time or offset");
  }
  return new Date(ms).toISOString();
}

function calendarDate(value: string): string {
  if (!dateOnly(value)) throw new Error("Missing provider event date");
  return value;
}

function googleEvent(event: GoogleEvent): Event {
  const version = etag(event.etag);
  const allDay = Boolean(event.start.date);
  return {
    id: event.id,
    title: event.summary ?? "",
    location: event.location ?? "",
    allDay,
    version,
    start: allDay
      ? calendarDate(event.start.date!)
      : timed(event.start.dateTime!),
    end: allDay ? calendarDate(event.end.date!) : timed(event.end.dateTime!),
    readOnly: readOnly(
      version,
      Boolean(event.recurringEventId || event.recurrence?.length),
      Boolean(
        event.eventType && event.eventType !== "default" ||
          event.attendees?.length ||
          event.attendeesOmitted || event.locked ||
          event.organizer?.self === false,
      ),
    ),
  };
}

function graphTime(value: GraphTime): string {
  if (value.timeZone !== "UTC") {
    throw new Error("Microsoft returned an unexpected timezone");
  }
  return timed(
    value.dateTime.endsWith("Z") ? value.dateTime : value.dateTime + "Z",
  );
}

// Graph accepts Windows and IANA zone names. Territory 001 is CLDR's global mapping.
const graphZones = new Map(
  cldrZones.supplemental.windowsZones.mapTimezones
    .filter(({ mapZone }) => mapZone._territory === "001")
    .map(({ mapZone }) => [mapZone._other, mapZone._type]),
);
const dateFormats = new Map<string, Intl.DateTimeFormat>();

function graphDate(value: GraphTime, originalZone?: string): string {
  // Graph can also return the all-day boundary directly as a floating midnight.
  if (/T00:00:00(?:\.0+)?Z?$/.test(value.dateTime)) {
    return calendarDate(value.dateTime.slice(0, 10));
  }
  if (!originalZone) {
    upstream("Microsoft omitted the original all-day timezone.");
  }
  const zone = graphZones.get(originalZone) ?? originalZone;
  let format = dateFormats.get(zone);
  if (!format) {
    format = new Intl.DateTimeFormat("sv-SE", {
      timeZone: zone,
      year: "numeric",
      month: "2-digit",
      day: "2-digit",
    });
    dateFormats.set(zone, format);
  }
  return calendarDate(format.format(new Date(graphTime(value))));
}

function graphEvent(event: GraphEvent, header?: string | null): Event {
  const version = etag(event["@odata.etag"] ?? header);
  const allDay = Boolean(event.isAllDay);
  return {
    id: event.id,
    title: event.subject ?? "",
    location: event.location?.displayName ?? "",
    allDay,
    version,
    start: allDay
      ? graphDate(event.start, event.originalStartTimeZone)
      : graphTime(event.start),
    end: allDay
      ? graphDate(event.end, event.originalEndTimeZone)
      : graphTime(event.end),
    readOnly: readOnly(
      version,
      Boolean(
        event.type && event.type !== "singleInstance" || event.seriesMasterId,
      ),
      Boolean(
        event.attendees?.length || event.isOrganizer === false ||
          event.isOnlineMeeting,
      ),
    ),
  };
}

function googlePayload(draft: Draft, times: boolean, existing?: GoogleEvent) {
  function time(value: string, previous?: GoogleTime) {
    return draft.allDay ? { date: value } : {
      dateTime: value,
      ...(previous?.timeZone ? { timeZone: previous.timeZone } : {}),
    };
  }
  return {
    summary: draft.title,
    location: draft.location,
    ...(times
      ? {
        start: time(draft.start, existing?.start),
        end: time(draft.end, existing?.end),
      }
      : {}),
  };
}

function graphPayload(draft: Draft, times: boolean, existing?: GraphEvent) {
  function time(value: string) {
    return {
      dateTime: draft.allDay ? value + "T00:00:00" : value.slice(0, -1),
      timeZone: "UTC",
    };
  }
  return {
    subject: draft.title,
    ...(existing?.location?.displayName === draft.location ||
        (!existing?.location && !draft.location)
      ? {}
      : { location: { displayName: draft.location } }),
    ...(times
      ? {
        isAllDay: draft.allDay,
        start: time(draft.start),
        end: time(draft.end),
      }
      : {}),
  };
}

export function paddedRange(range: Range): [string, string] {
  return [
    new Date(
      Math.min(
        Date.parse(range.start),
        Date.parse(range.startDate) - 86_400_000,
      ),
    ).toISOString(),
    new Date(
      Math.max(Date.parse(range.end), Date.parse(range.endDate) + 86_400_000),
    ).toISOString(),
  ];
}

const graphFields =
  "id,subject,location,start,end,originalStartTimeZone,originalEndTimeZone,isAllDay,isCancelled,type,seriesMasterId,isOrganizer,isOnlineMeeting,attendees";

async function paginate<T>(
  start: URL,
  get: (url: URL) => Promise<Response>,
  extract: (
    data: {
      items?: T[];
      value?: T[];
      nextPageToken?: string;
      "@odata.nextLink"?: string;
    },
  ) => [T[], URL | null],
) {
  const items: T[] = [];
  let next: URL | null = start;
  for (let page = 0; next && page < 8; page++) {
    if (
      next.origin !== start.origin || next.pathname !== start.pathname ||
      next.username || next.password || next.hash
    ) upstream();
    const [batch, following]: [T[], URL | null] = extract(
      await json(await get(next)),
    );
    if (!Array.isArray(batch)) upstream();
    items.push(...batch);
    next = following;
  }
  return {
    items,
    warnings: next
      ? [
        "The provider returned more results. Narrow the date range to see remaining events.",
      ]
      : [],
  };
}

export function cloud(
  provider: OAuthName,
  accessToken: string,
  send?: Transport,
): Adapter {
  const google = provider === "google";
  const base = google ? googleBase : graphBase;
  const calendarPath = (id: string) =>
    (google ? "calendars/" : "me/calendars/") + pathPart(id) + "/";
  const eventPath = (id: string, event?: string) =>
    calendarPath(id) + "events" +
    (event === undefined ? "" : "/" + pathPart(event));
  function call(
    url: string | URL,
    method = "GET",
    data?: unknown,
    version?: string,
  ) {
    const headers = new Headers({
      Authorization: "Bearer " + accessToken,
      Accept: "application/json",
    });
    if (!google) {
      headers.set("Prefer", 'IdType="ImmutableId", outlook.timezone="UTC"');
    }
    if (data !== undefined) headers.set("Content-Type", "application/json");
    if (version) headers.set("If-Match", version);
    return request(new URL(url, base), {
      method,
      headers,
      body: data === undefined ? undefined : JSON.stringify(data),
    }, send);
  }
  function pages<T>(url: URL) {
    return paginate<T>(url, call, (data) => {
      if (google) {
        const next = data.nextPageToken ? new URL(url) : null;
        if (next) next.searchParams.set("pageToken", data.nextPageToken!);
        return [data.items ?? [], next];
      }
      return [
        data.value ?? [],
        data["@odata.nextLink"] ? new URL(data["@odata.nextLink"]) : null,
      ];
    });
  }
  async function getRaw(id: string, event: string) {
    const url = new URL(eventPath(id, event), base);
    if (google) url.searchParams.set("timeZone", "UTC");
    else url.searchParams.set("$select", graphFields + ",changeKey");
    const response = await call(url);
    const raw = await json<GoogleEvent | GraphEvent>(response);
    return {
      raw,
      normalized: google
        ? googleEvent(raw as GoogleEvent)
        : graphEvent(raw as GraphEvent, response.headers.get("etag")),
    };
  }
  return {
    async calendars() {
      const url = new URL(
        google ? "users/me/calendarList" : "me/calendars",
        base,
      );
      if (google) url.searchParams.set("maxResults", "200");
      else url.searchParams.set("$select", "id,name,canEdit");
      const { items, warnings } = await pages<{
        id: string;
        summary?: string;
        summaryOverride?: string;
        accessRole?: string;
        name?: string;
        canEdit?: boolean;
      }>(url);
      const calendars: Calendar[] = items.map((item) => ({
        id: item.id,
        name: item.summaryOverride || item.summary || item.name || "Calendar",
        writable: google
          ? item.accessRole === "owner" || item.accessRole === "writer"
          : item.canEdit === true,
      }));
      return { items: calendars, warnings };
    },
    async list(id, range) {
      const url = new URL(
        calendarPath(id) + (google ? "events" : "calendarView"),
        base,
      );
      const [start, end] = paddedRange(range);
      const params = google
        ? {
          timeMin: start,
          timeMax: end,
          maxResults: "150",
          singleEvents: "true",
          showDeleted: "false",
          timeZone: "UTC",
        }
        : {
          startDateTime: start,
          endDateTime: end,
          "$top": "150",
          "$select": graphFields + ",changeKey",
        };
      for (const [key, value] of Object.entries(params)) {
        if (value) url.searchParams.set(key, value);
      }
      const { items, warnings } = await pages<GoogleEvent | GraphEvent>(url);
      const events: Event[] = [];
      let skipped = false;
      for (const item of items) {
        try {
          if (
            google && (item as GoogleEvent).status === "cancelled" ||
            !google && (item as GraphEvent).isCancelled
          ) continue;
          const event = google
            ? googleEvent(item as GoogleEvent)
            : graphEvent(item as GraphEvent);
          if (!event.id || !event.start || !event.end) {
            throw new Error("Incomplete provider event");
          }
          if (overlaps(event, range)) events.push(event);
        } catch {
          skipped = true;
        }
      }
      if (skipped) {
        warnings.push(
          "Some events had times or identifiers the portal could not read.",
        );
      }
      return { items: events, warnings };
    },
    async get(id, event) {
      return (await getRaw(id, event)).normalized;
    },
    async create(id, draft, key) {
      if (!google) {
        checkResponse(
          await call(eventPath(id), "POST", {
            ...graphPayload(draft, true),
            transactionId: key,
          }),
        );
        return;
      }
      const event = key.replaceAll("-", "");
      const marker = await digest(JSON.stringify(draft));
      const response = await call(eventPath(id), "POST", {
        ...googlePayload(draft, true),
        id: event,
        extendedProperties: { private: { calendarPortalRequest: marker } },
      });
      if (response.status === 409) {
        const existing = (await getRaw(id, event)).raw as GoogleEvent;
        if (
          existing.extendedProperties?.private?.calendarPortalRequest !== marker
        ) conflict();
      } else checkResponse(response);
    },
    async update(id, event, version, draft) {
      const { raw, normalized } = await getRaw(id, event);
      requireEditable(normalized, version);
      const times = changedTimes(normalized, draft);
      const data = google
        ? googlePayload(draft, times, raw as GoogleEvent)
        : graphPayload(draft, times, raw as GraphEvent);
      checkResponse(await call(eventPath(id, event), "PATCH", data, version));
    },
    async remove(id, event, version) {
      const { normalized } = await getRaw(id, event);
      requireEditable(normalized, version);
      checkResponse(
        await call(eventPath(id, event), "DELETE", undefined, version),
      );
    },
  };
}
