import { DOMParser, type Element } from "npm:@xmldom/xmldom@0.9.12";
import ICAL from "npm:ical.js@2.2.1";
import {
  type Adapter,
  boundedText,
  type Calendar,
  CalendarError,
  changedTimes,
  checkResponse,
  conflict,
  type Draft,
  etag,
  type Event,
  hasControls,
  invalid,
  type Listing,
  overlaps,
  type Range,
  readOnly,
  request,
  requireEditable,
  type Transport,
  upstream,
} from "./core.ts";
import { paddedRange } from "./cloud.ts";
import { digest } from "./secrets.ts";
import type { DavCredentials } from "./store.ts";

const dav = "DAV:";
const cal = "urn:ietf:params:xml:ns:caldav";
const recurrenceWarning =
  "Some CalDAV events use recurrence or timezones the portal could not display. Check them in the provider’s calendar.";

function safeUrl(input: string, base?: URL): URL {
  let url;
  try {
    url = new URL(input, base);
  } catch {
    return invalid("Enter a valid HTTPS CalDAV URL.");
  }
  if (
    url.protocol !== "https:" || url.port || url.username || url.password ||
    url.search || url.hash ||
    !/^[a-z0-9-]+(?:\.[a-z0-9-]+)+$/i.test(url.hostname) ||
    /\d$/.test(url.hostname.split(".").at(-1)!) ||
    /\\/.test(input) || /%(?:00|2f|5c|25)/i.test(url.pathname) ||
    hasControls(input) || input.includes(" ")
  ) {
    invalid(
      "Use an HTTPS CalDAV URL on a configured hostname with no credentials, query, or fragment.",
    );
  }
  return url;
}

const iCloudOrigin = "https://caldav.icloud.com";

function iCloudUrl(url: URL): boolean {
  return url.origin === iCloudOrigin ||
    /^p[0-9]+-caldav\.icloud\.com$/.test(url.hostname);
}

function nodes(element: Element, ns: string, name: string): Element[] {
  return Array.from(element.childNodes).filter((node): node is Element => {
    const child = node as Element;
    return node.nodeType === 1 && child.namespaceURI === ns &&
      child.localName === name;
  });
}

function property(
  elements: Element[],
  ns: string,
  name: string,
): Element | undefined {
  return elements.flatMap((element) => nodes(element, ns, name))[0];
}

function props(element: Element): Element[] {
  return nodes(element, dav, "propstat")
    .filter((node) =>
      /\s200(?:\s|$)/.test(property([node], dav, "status")?.textContent ?? "")
    )
    .flatMap((node) => nodes(node, dav, "prop"));
}

function multistatus(text: string): Element[] {
  if (/<!DOCTYPE/i.test(text)) upstream();
  try {
    const doc = new DOMParser({
      onError(level, message) {
        if (level !== "warning") throw new Error(message);
      },
    }).parseFromString(text, "application/xml");
    const root = doc.documentElement;
    if (
      doc.doctype || !root || root.localName !== "multistatus" ||
      root.namespaceURI !== dav
    ) upstream();
    return nodes(root, dav, "response");
  } catch {
    return upstream();
  }
}

const namespaces = 'xmlns:D="DAV:" xmlns:C="urn:ietf:params:xml:ns:caldav"';
const discovery =
  "<D:resourcetype/><D:displayname/><D:current-user-principal/><D:current-user-privilege-set/>" +
  "<C:calendar-home-set/><C:supported-calendar-component-set/>";

function calendarCollection(row: Element): Omit<Calendar, "id"> | null {
  const p = props(row);
  const resources = property(p, dav, "resourcetype");
  if (!resources || !property([resources], cal, "calendar")) return null;
  const components = property(p, cal, "supported-calendar-component-set");
  if (
    components &&
    !nodes(components, cal, "comp").some((e) =>
      e.getAttribute("name") === "VEVENT"
    )
  ) return null;
  const privileges = property(p, dav, "current-user-privilege-set");
  const permissions = privileges ? nodes(privileges, dav, "privilege") : [];
  return {
    name: property(p, dav, "displayname")?.textContent || "Calendar",
    writable: !privileges ||
      ["all", "write"].some((name) => property(permissions, dav, name)) ||
      ["write-content", "bind", "unbind"].every((name) =>
        property(permissions, dav, name)
      ),
  };
}

function withSlash(url: URL): string {
  return url.pathname.endsWith("/") ? url.pathname : url.pathname + "/";
}

function eventTime(time: ICAL.Time | null | undefined): string {
  if (!time) throw new Error("Missing calendar time");
  if (time.isDate) return time.toString();
  if (time.zone === ICAL.Timezone.localTimezone) {
    throw new Error("Floating or unrecognized calendar timezone");
  }
  return new Date(time.toUnixTime() * 1000).toISOString();
}

function normalized(
  event: ICAL.Event,
  id: string,
  version: string | null,
  recurring: boolean,
  start = event.startDate,
  end = event.endDate,
): Event {
  const managed = event.component.hasProperty("organizer") ||
    event.component.hasProperty("attendee");
  return {
    id,
    version,
    title: event.summary ?? "",
    location: event.location ?? "",
    allDay: start.isDate,
    start: eventTime(start),
    end: eventTime(end),
    readOnly: readOnly(version, recurring, managed),
  };
}

function parseResource(text: string) {
  const root = new ICAL.Component(ICAL.parse(text));
  if (root.name !== "vcalendar") throw new Error("Missing VCALENDAR");
  const components = root.getAllSubcomponents("vevent");
  const master = components.filter((event) =>
    !event.hasProperty("recurrence-id")
  );
  const exceptions = components.filter((event) =>
    event.hasProperty("recurrence-id")
  );
  const uid = components[0]?.getFirstPropertyValue("uid");
  if (
    !uid || master.length > 1 ||
    components.some((item) => item.getFirstPropertyValue("uid") !== uid)
  ) {
    throw new Error("Unrecognized calendar resource");
  }
  return { root, master: master[0], exceptions };
}

function isCancelled(event: ICAL.Component) {
  return event.getFirstPropertyValue("status") === "CANCELLED";
}

function expanded(
  text: string,
  id: string,
  version: string | null,
  range: Range,
  budget: { left: number },
): Event[] {
  const { master, exceptions } = parseResource(text);
  if (master && isCancelled(master)) return [];
  if (
    exceptions.some((item) =>
      item.getFirstProperty("recurrence-id")?.getParameter("range")
    )
  ) {
    throw new Error("Range recurrence override");
  }
  const occurrences = new Map<string, Event>();
  for (const component of exceptions) {
    if (isCancelled(component)) continue;
    const event = new ICAL.Event(component);
    const item = normalized(
      event,
      id + "#" + eventTime(event.recurrenceId),
      version,
      true,
    );
    if (overlaps(item, range)) occurrences.set(item.id, item);
  }
  if (!master) return [...occurrences.values()];
  const event = new ICAL.Event(master, { exceptions });
  if (!event.isRecurring() && !exceptions.length) {
    const item = normalized(event, id, version, false);
    return overlaps(item, range) ? [item] : [];
  }
  const until = Date.parse(event.startDate.isDate ? range.endDate : range.end);
  const iterator = event.iterator();
  while (budget.left > 0) {
    budget.left--;
    const time = iterator.next();
    if (!time || Date.parse(eventTime(time)) >= until) {
      return [...occurrences.values()];
    }
    const details = event.getOccurrenceDetails(time);
    if (isCancelled(details.item.component)) continue;
    const item = normalized(
      details.item,
      id + "#" + eventTime(time),
      version,
      true,
      details.startDate,
      details.endDate,
    );
    if (overlaps(item, range)) occurrences.set(item.id, item);
  }
  throw new Error("Calendar recurrence limit");
}

function putTimes(event: ICAL.Component, draft: Draft) {
  const time = (input: string) =>
    ICAL.Time.fromString(
      draft.allDay ? input : input.replace(/\.\d{3}Z$/, "Z"),
      undefined,
    );
  event.removeAllProperties("duration");
  event.removeAllProperties("dtstart");
  event.removeAllProperties("dtend");
  event.addPropertyWithValue("dtstart", time(draft.start));
  event.addPropertyWithValue("dtend", time(draft.end));
}

function patchFields(event: ICAL.Component, draft: Draft) {
  event.updatePropertyWithValue("summary", draft.title);
  if (draft.location || event.hasProperty("location")) {
    event.updatePropertyWithValue("location", draft.location);
  }
  event.updatePropertyWithValue(
    "dtstamp",
    ICAL.Time.fromJSDate(new Date(), true),
  );
}

export function caldav(
  credentials: DavCredentials,
  allowlist: string,
  send?: Transport,
): Adapter {
  const entry = safeUrl(credentials.url);
  const origins = new Set(allowlist.split(",").map((origin) => origin.trim()));
  const appleDiscovery = origins.has(iCloudOrigin) && iCloudUrl(entry);
  if (!origins.has(entry.origin) && !appleDiscovery) {
    throw new CalendarError(
      400,
      "caldav_origin",
      "This CalDAV server is outside the configured list of HTTPS origins.",
    );
  }
  if (credentials.username.includes(":")) {
    invalid("The CalDAV username cannot contain a colon.");
  }
  const secret = new TextEncoder().encode(
    credentials.username + ":" + credentials.password,
  );
  const authorization = "Basic " + btoa(String.fromCharCode(...secret));
  function manualDestination(target: string | null, base: URL): string {
    if (target) {
      try {
        const url = safeUrl(target, base);
        if (
          origins.has(url.origin) && url.href !== base.href &&
          (!appleDiscovery || iCloudUrl(url))
        ) {
          return "Enter this final CalDAV HTTPS URL and reconnect. " + url.href;
        }
      } catch {
        // Only reveal destinations on the deployment allowlist.
      }
    }
    return "Enter your provider’s final CalDAV HTTPS URL.";
  }
  function href(value: string, base: URL) {
    const url = safeUrl(value, base);
    if (url.origin !== entry.origin && !(appleDiscovery && iCloudUrl(url))) {
      throw new CalendarError(
        400,
        "caldav_origin",
        manualDestination(value, base),
      );
    }
    return url;
  }
  async function sendDav(url: URL, init: RequestInit) {
    const headers = new Headers(init.headers);
    headers.set("Authorization", authorization);
    return await request(href(url.href, entry), { ...init, headers }, send);
  }

  function redirected(response: Response) {
    return response.status >= 300 && response.status < 400;
  }

  function refuseRedirect(response: Response, url: URL): never {
    throw new CalendarError(
      400,
      "caldav_redirect",
      manualDestination(response.headers.get("location"), url),
    );
  }

  async function call(url: URL, init: RequestInit) {
    const response = await sendDav(url, init);
    if (redirected(response)) refuseRedirect(response, url);
    return response;
  }

  function queryOptions(
    method: "PROPFIND" | "REPORT",
    depth: string,
    body: string,
  ): RequestInit {
    return {
      method,
      headers: {
        Depth: depth,
        "Content-Type": "application/xml; charset=utf-8",
      },
      body,
    };
  }

  async function readMultiStatus(response: Response) {
    checkResponse(response);
    if (response.status !== 207) upstream();
    return multistatus(await boundedText(response));
  }

  async function probe(url: URL, depth: string, redirects: { left: number }) {
    const options = queryOptions(
      "PROPFIND",
      depth,
      `<D:propfind ${namespaces}><D:prop>${discovery}</D:prop></D:propfind>`,
    );
    while (true) {
      const response = await sendDav(url, options);
      if (!redirected(response)) {
        return { rows: await readMultiStatus(response), url };
      }
      const location = response.headers.get("location");
      if (
        !appleDiscovery || !redirects.left || !location ||
        ![301, 302, 307, 308].includes(response.status)
      ) {
        refuseRedirect(response, url);
      }

      let target;
      try {
        target = safeUrl(location, url);
      } catch {
        refuseRedirect(response, url);
      }
      if (!iCloudUrl(target) || target.href === url.href) {
        refuseRedirect(response, url);
      }
      // The exact Apple realm is enabled by the canonical allowlist entry. Only
      // PROPFIND follows these redirects, retaining its method, depth and body.
      await response.body?.cancel().catch(() => undefined);
      redirects.left--;
      url = target;
    }
  }

  function calendarIdentity(url: URL) {
    return url.origin === entry.origin ? url.pathname : url.href;
  }

  function calendarUrl(id: string) {
    if (
      (!id.startsWith("/") || id.startsWith("//")) &&
      !(appleDiscovery && id.startsWith("https://"))
    ) {
      invalid("Invalid CalDAV calendar.");
    }
    return href(id, entry);
  }
  function resourceUrl(calendar: string, id: string) {
    const collection = calendarUrl(calendar);
    const prefix = withSlash(collection);
    if (
      !id.startsWith(prefix) || id.slice(prefix.length).includes("/") ||
      !id.slice(prefix.length)
    ) {
      invalid("Invalid CalDAV object identifier.");
    }
    const url = href(id, collection);
    if (url.pathname !== id) invalid("Invalid CalDAV object identifier.");
    return url;
  }
  async function getRaw(calendar: string, id: string) {
    if (id.includes("#")) {
      throw new CalendarError(
        400,
        "recurring_event",
        "Read recurring CalDAV events from the date-range listing.",
      );
    }
    const url = resourceUrl(calendar, id);
    const response = await call(url, {
      method: "GET",
      headers: { Accept: "text/calendar" },
    });
    checkResponse(response);
    const { root, master, exceptions } = parseResource(
      await boundedText(response),
    );
    if (!master || isCancelled(master)) {
      throw new CalendarError(404, "not_found", "This event no longer exists.");
    }
    const event = new ICAL.Event(master);
    const revision = etag(response.headers.get("etag"));
    const version = revision?.startsWith("W/") ? null : revision;
    return {
      url,
      root,
      master,
      event: normalized(
        event,
        id,
        version,
        event.isRecurring() || exceptions.length > 0,
      ),
    };
  }
  return {
    async calendars() {
      const redirects = { left: 3 };
      const initial = await probe(entry, "0", redirects);
      const first = initial.rows[0];
      if (!first) upstream();
      const direct = calendarCollection(first);
      if (direct) {
        return {
          items: [{ ...direct, id: calendarIdentity(initial.url) }],
          warnings: [],
        };
      }
      function linked(row: Element, ns: string, name: string) {
        const node = property(props(row), ns, name);
        return node && property([node], dav, "href")?.textContent?.trim();
      }
      let homeValue = linked(first, cal, "calendar-home-set");
      let base = initial.url;
      if (!homeValue) {
        const principal = linked(first, dav, "current-user-principal");
        if (principal) {
          const principalResult = await probe(
            href(principal, base),
            "0",
            redirects,
          );
          base = principalResult.url;
          const principalRow = principalResult.rows[0];
          if (principalRow) {
            homeValue = linked(principalRow, cal, "calendar-home-set");
          }
        }
      }
      const home = homeValue ? href(homeValue, base) : initial.url;
      const listing = await probe(home, "1", redirects);
      const calendars = new Map<string, Calendar>();
      for (const row of listing.rows) {
        const collection = calendarCollection(row);
        const value = property([row], dav, "href")?.textContent?.trim();
        if (!collection || !value) continue;
        const url = href(value, listing.url);
        if (
          url.pathname !== listing.url.pathname &&
          !url.pathname.startsWith(withSlash(listing.url))
        ) continue;
        const id = calendarIdentity(url);
        calendars.set(id, { ...collection, id });
      }
      return { items: [...calendars.values()], warnings: [] };
    },
    async list(id, range) {
      const calendar = calendarUrl(id);
      const [start, end] = paddedRange(range).map((value) =>
        value.slice(0, 19).replace(/[-:]/g, "") + "Z"
      );
      const response = await call(
        calendar,
        queryOptions(
          "REPORT",
          "1",
          `<C:calendar-query ${namespaces}><D:prop><D:getetag/><C:calendar-data/></D:prop><C:filter>` +
            '<C:comp-filter name="VCALENDAR"><C:comp-filter name="VEVENT">' +
            `<C:time-range start="${start}" end="${end}"/></C:comp-filter></C:comp-filter></C:filter></C:calendar-query>`,
        ),
      );
      const rows = await readMultiStatus(response);
      const result: Listing = { items: [], warnings: [] };
      const budget = { left: 10_000 };
      let skipped = false;
      for (const row of rows) {
        try {
          const value = property([row], dav, "href")?.textContent?.trim();
          const fields = props(row);
          const raw = property(fields, cal, "calendar-data")?.textContent;
          if (!value || !raw) throw new Error("Missing calendar data");
          const url = href(value, calendar);
          if (url.origin !== calendar.origin) {
            throw new Error("CalDAV object is outside this calendar origin");
          }
          const path = url.pathname;
          resourceUrl(id, path);
          const candidate = etag(property(fields, dav, "getetag")?.textContent);
          const version = candidate?.startsWith("W/") ? null : candidate;
          result.items.push(...expanded(raw, path, version, range, budget));
        } catch {
          skipped = true;
        }
        if (result.items.length > 1200) {
          result.items.length = 1200;
          result.warnings.push(
            "The calendar returned more events. Narrow the date range to see remaining events.",
          );
          break;
        }
      }
      if (skipped) result.warnings.push(recurrenceWarning);
      return result;
    },
    async get(calendar, id) {
      return (await getRaw(calendar, id)).event;
    },
    async create(calendar, draft, key) {
      const path = withSlash(calendarUrl(calendar)) + key + ".ics";
      const url = resourceUrl(calendar, path);
      const root = new ICAL.Component("vcalendar");
      root.addPropertyWithValue("version", "2.0");
      root.addPropertyWithValue("prodid", "-//Nimbra//Calendar Portal//EN");
      const event = new ICAL.Component("vevent");
      event.addPropertyWithValue("uid", key);
      const marker = await digest(JSON.stringify(draft));
      event.addPropertyWithValue("x-nimbra-create", marker);
      patchFields(event, draft);
      putTimes(event, draft);
      root.addSubcomponent(event);
      const response = await call(url, {
        method: "PUT",
        headers: {
          "Content-Type": "text/calendar; charset=utf-8",
          "If-None-Match": "*",
        },
        body: root.toString() + "\r\n",
      });
      if (response.status === 412 || response.status === 409) {
        const existing = (await getRaw(calendar, path)).master;
        if (
          existing.getFirstPropertyValue("uid") !== key ||
          existing.getFirstPropertyValue("x-nimbra-create") !== marker
        ) conflict();
      } else checkResponse(response);
    },
    async update(calendar, id, version, draft) {
      const current = await getRaw(calendar, id);
      requireEditable(current.event, version);
      if (changedTimes(current.event, draft)) putTimes(current.master, draft);
      patchFields(current.master, draft);
      const sequence = Number(
        current.master.getFirstPropertyValue("sequence") ?? 0,
      );
      current.master.updatePropertyWithValue("sequence", sequence + 1);
      checkResponse(
        await call(current.url, {
          method: "PUT",
          headers: {
            "Content-Type": "text/calendar; charset=utf-8",
            "If-Match": version,
          },
          body: current.root.toString() + "\r\n",
        }),
      );
    },
    async remove(calendar, id, version) {
      const current = await getRaw(calendar, id);
      requireEditable(current.event, version);
      checkResponse(
        await call(current.url, {
          method: "DELETE",
          headers: { "If-Match": version },
        }),
      );
    },
  };
}
