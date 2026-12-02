import { caldav } from "./caldav.ts";
import { cloud } from "./cloud.ts";
import {
  CalendarError,
  parseDraft,
  parseRange,
  type Transport,
} from "./core.ts";
import { makeSecrets, randomToken } from "./secrets.ts";

function transport(
  send: (url: string | URL, init?: RequestInit) => Response,
): Transport {
  return (url, init) => Promise.resolve(send(url, init));
}

export function assert(
  value: unknown,
  message = "Assertion failed",
): asserts value {
  if (!value) throw new Error(message);
}

export async function refuses(run: () => unknown, code: string) {
  try {
    await run();
  } catch (error) {
    assert(
      error instanceof CalendarError && error.code === code,
      `Expected ${code}, got ${error}`,
    );
    return;
  }
  throw new Error("Expected " + code);
}

export const range = {
  startDate: "2026-03-20",
  endDate: "2026-04-04",
  start: "2026-03-19T23:00:00.000Z",
  end: "2026-04-03T22:00:00.000Z",
};
const draft = {
  title: "Test",
  location: "Room B",
  allDay: true,
  start: "2026-03-30",
  end: "2026-03-31",
};
const key = "12345678-4321-1234-8021-567812345678";
const quoted = '"original"';

Deno.test("validate dates and date ranges before provider use", async () => {
  assert(parseDraft(draft).end === draft.end);
  assert(parseRange(range).start === range.start);
  await refuses(
    () => parseDraft({ ...draft, start: "2026-02-31" }),
    "invalid_request",
  );
  await refuses(
    () =>
      parseDraft({
        ...draft,
        allDay: false,
        start: "2026-12-01T10:00:00+01:00",
      }),
    "invalid_request",
  );
  await refuses(
    () => parseDraft({ ...draft, end: draft.start }),
    "invalid_request",
  );
  await refuses(
    () => parseRange({ ...range, end: "2026-10-04T22:00:00.000Z" }),
    "invalid_request",
  );
});

Deno.test("credential encryption binds rows and references bind calendar IDs to accounts", async () => {
  const secrets = await makeSecrets(randomToken());
  const encrypted = await secrets.seal(
    { password: "example-secret" },
    "user-a",
  );
  const second = await secrets.seal({ password: "example-secret" }, "user-a");
  assert(encrypted !== second && !encrypted.includes("example-secret"));
  assert(
    (await secrets.open<{ password: string }>(encrypted, "user-a")).password ===
      "example-secret",
  );
  assert(await secrets.open(encrypted, "user-b").then(() => false, () => true));
  const reference = await secrets.reference("account-a", "/collection/");
  assert(reference === await secrets.reference("account-a", "/collection/"));
  assert(
    await secrets.verifyReference("account-a", reference) === "/collection/",
  );
  await refuses(
    () => secrets.verifyReference("account-b", reference),
    "invalid_calendar",
  );
  await refuses(
    () => secrets.verifyReference("account-a", reference + "other"),
    "invalid_calendar",
  );
});

Deno.test("Google pages occurrences, deduplicates creates, and sends provider preconditions", async () => {
  const live = {
    id: "ev",
    etag: quoted,
    summary: "Existing",
    start: { date: draft.start },
    end: { date: draft.end },
  };
  let created: Record<string, unknown> | undefined;
  let writes = 0;
  let race = true;
  const send = transport((target, init) => {
    const url = new URL(target);
    const headers = new Headers(init?.headers);
    assert(
      headers.get("authorization") === "Bearer fake-google" &&
        init?.redirect === "manual",
    );
    assert(url.origin === "https://www.googleapis.com");
    if (init?.method === "POST") {
      if (created) return new Response(null, { status: 409 });
      created = JSON.parse(String(init.body));
      return Response.json(created);
    }
    if (init?.method === "PATCH" || init?.method === "DELETE") {
      assert(headers.get("if-match") === quoted);
      writes++;
      return new Response(null, { status: race ? 412 : 204 });
    }
    if (url.pathname.endsWith("/events")) {
      assert(url.searchParams.get("singleEvents") === "true");
      const items = url.searchParams.has("pageToken")
        ? [{ ...live, id: "series-20", recurringEventId: "series" }]
        : [live, { id: "cancelled", status: "cancelled" }];
      return Response.json({
        items,
        nextPageToken: url.searchParams.has("pageToken") ? undefined : "page2",
      });
    }
    if (url.pathname.endsWith("/ev")) return Response.json(live);
    assert(created && url.pathname.endsWith("/" + key.replaceAll("-", "")));
    return Response.json(created);
  });
  const provider = cloud("google", "fake-google", send);
  const items = (await provider.list("test@example.invalid", range)).items;
  assert(
    items.length === 2 && items[0].start === draft.start &&
      items[1].readOnly?.includes("recurring"),
  );
  await provider.create("test@example.invalid", draft, key);
  await provider.create("test@example.invalid", draft, key);
  await refuses(
    () =>
      provider.create(
        "test@example.invalid",
        { ...draft, title: "Different" },
        key,
      ),
    "conflict",
  );
  await refuses(
    () => provider.update("test@example.invalid", "ev", '"stale"', draft),
    "conflict",
  );
  assert(writes === 0);
  await refuses(
    () => provider.update("test@example.invalid", "ev", quoted, draft),
    "conflict",
  );
  race = false;
  await provider.update("test@example.invalid", "ev", quoted, draft);
  await provider.remove("test@example.invalid", "ev", quoted);
  assert(Number(writes) === 3);
});

Deno.test("Graph immutable IDs, UTC times, retry key, and guarded next links", async () => {
  const live = {
    id: "immutable",
    "@odata.etag": 'W/"key"',
    type: "singleInstance",
    isOrganizer: true,
    subject: "Existing",
    start: { dateTime: "2026-03-30T09:00:00.0000000", timeZone: "UTC" },
    end: { dateTime: "2026-03-30T10:00:00.0000000", timeZone: "UTC" },
  };
  const methods: string[] = [];
  let injectedLink = false;
  const send = transport((target, init) => {
    const url = new URL(target);
    const headers = new Headers(init?.headers);
    assert(
      url.origin === "https://graph.microsoft.com" &&
        init?.redirect === "manual",
    );
    assert(
      headers.get("Prefer")?.includes('IdType="ImmutableId"') &&
        headers.get("Prefer")?.includes('"UTC"'),
    );
    methods.push(init?.method ?? "GET");
    if (init?.method === "POST") {
      assert(JSON.parse(String(init.body)).transactionId === key);
      return Response.json(live, { status: 201 });
    }
    if (init?.method === "PATCH" || init?.method === "DELETE") {
      assert(headers.get("if-match") === live["@odata.etag"]);
      return new Response(null, { status: 412 });
    }
    if (url.pathname.endsWith("/calendarView")) {
      return Response.json({
        value: [live],
        "@odata.nextLink": injectedLink
          ? "https://other.invalid/bad"
          : undefined,
      });
    }
    return Response.json(live);
  });
  const provider = cloud("microsoft", "fake-microsoft", send);
  const [event] = (await provider.list("calendar-id", range)).items;
  assert(
    event.start === "2026-03-30T09:00:00.000Z" && event.id === "immutable",
  );
  await provider.create("calendar-id", draft, key);
  await refuses(
    () => provider.update("calendar-id", event.id, event.version!, draft),
    "conflict",
  );
  await refuses(
    () => provider.remove("calendar-id", event.id, event.version!),
    "conflict",
  );
  injectedLink = true;
  await refuses(() => provider.list("calendar-id", range), "provider_error");
  assert(methods.join(",") === "GET,POST,GET,PATCH,GET,DELETE,GET");
});

Deno.test("Graph all-day dates use the original zones before range filtering", async () => {
  const live = {
    id: "day",
    isAllDay: true,
    "@odata.etag": quoted,
    originalStartTimeZone: "W. Europe Standard Time",
    originalEndTimeZone: "Europe/Berlin",
    // Both are local midnight on opposite sides of the Berlin DST transition.
    start: { timeZone: "UTC", dateTime: "2026-03-28T23:00:00.0000000" },
    end: { timeZone: "UTC", dateTime: "2026-03-29T22:00:00.0000000" },
  };
  const provider = cloud(
    "microsoft",
    "fake",
    transport((target) => {
      const url = new URL(target);
      const fields = url.searchParams.get("$select")!.split(",");
      assert(
        fields.includes("originalStartTimeZone") &&
          fields.includes("originalEndTimeZone"),
      );
      return Response.json(
        url.pathname.endsWith("/calendarView") ? { value: [live] } : live,
      );
    }),
  );
  const day = {
    startDate: "2026-03-29",
    endDate: "2026-03-30",
    start: "2026-03-28T23:00:00Z",
    end: "2026-03-29T22:00:00Z",
  };
  const listed = await provider.list("cal", day);
  assert(listed.warnings.length === 0 && listed.items.length === 1);
  assert(
    listed.items[0].start === day.startDate &&
      listed.items[0].end === day.endDate,
  );
  const previous = await provider.list("cal", {
    ...day,
    startDate: "2026-03-28",
    endDate: day.startDate,
  });
  assert(previous.items.length === 0);
  const single = await provider.get("cal", live.id);
  assert(single.start === day.startDate && single.end === day.endDate);

  live.originalStartTimeZone =
    live.originalEndTimeZone =
      "Pacific Standard Time";
  live.start.dateTime = "2026-03-29T07:00:00";
  live.end.dateTime = "2026-03-30T07:00:00";
  assert((await provider.get("cal", live.id)).start === day.startDate);
  live.start.dateTime = "2026-03-29T00:00:00.0000000";
  live.end.dateTime = "2026-03-30T00:00:00.0000000";
  const midnight = await provider.get("cal", live.id);
  assert(midnight.start === day.startDate && midnight.end === day.endDate);
});

const base = "https://calendar.example.invalid";
const calendarId = "/dav/calendars/alice/personal/";
const resource = calendarId + "example.ics";
const ics = [
  "BEGIN:VCALENDAR",
  "VERSION:2.0",
  "PRODID:-//Test//EN",
  "BEGIN:VTIMEZONE",
  "TZID:Europe/Prague",
  "BEGIN:STANDARD",
  "DTSTART:20251026T030000",
  "TZOFFSETFROM:+0200",
  "TZOFFSETTO:+0100",
  "RRULE:FREQ=YEARLY;BYMONTH=10;BYDAY=-1SU",
  "END:STANDARD",
  "BEGIN:DAYLIGHT",
  "DTSTART:20250330T020000",
  "TZOFFSETFROM:+0100",
  "TZOFFSETTO:+0200",
  "RRULE:FREQ=YEARLY;BYMONTH=3;BYDAY=-1SU",
  "END:DAYLIGHT",
  "END:VTIMEZONE",
  "BEGIN:VEVENT",
  "UID:event",
  "DTSTAMP:20260310T080000Z",
  "DTSTART;TZID=Europe/Prague:20260322T090000",
  "DTEND;TZID=Europe/Prague:20260322T100000",
  "RRULE:FREQ=WEEKLY;COUNT=4",
  "EXDATE;TZID=Europe/Prague:20260405T090000",
  "SUMMARY:Weekly",
  "END:VEVENT",
  "BEGIN:VEVENT",
  "UID:event",
  "DTSTAMP:20260310T080000Z",
  "RECURRENCE-ID;TZID=Europe/Prague:20260405T090000",
  "DTSTART;TZID=Europe/Prague:20260401T110000",
  "DTEND;TZID=Europe/Prague:20260401T120000",
  "SUMMARY:Moved",
  "END:VEVENT",
  "END:VCALENDAR",
  "",
].join("\r\n");
const standalone = [
  "BEGIN:VCALENDAR",
  "VERSION:2.0",
  "PRODID:-//Test//EN",
  "BEGIN:VEVENT",
  "UID:plain",
  "DTSTAMP:20260310T080000Z",
  "DTSTART;VALUE=DATE:20260330",
  "DTEND;VALUE=DATE:20260331",
  "SUMMARY:Existing",
  "DESCRIPTION:Retain this note",
  "END:VEVENT",
  "END:VCALENDAR",
  "",
].join("\r\n");
function xml(...rows: string[]) {
  return new Response(
    '<D:multistatus xmlns:D="DAV:" xmlns:C="urn:ietf:params:xml:ns:caldav">' +
      rows.join("") + "</D:multistatus>",
    { status: 207 },
  );
}
function row(href: string, values: string) {
  return `<D:response><D:href>${href}</D:href><D:propstat><D:prop>${values}</D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response>`;
}

Deno.test("CalDAV discovers calendars and expands timezone-aware recurrence and moved exceptions", async () => {
  const send = transport((target, init) => {
    const url = new URL(target);
    assert(url.origin === base && init?.redirect === "manual");
    assert(
      new Headers(init?.headers).get("authorization") ===
        "Basic " + btoa("alice:app-password"),
    );
    if (url.pathname === "/dav/") {
      return xml(
        row(
          "/dav/",
          "<D:current-user-principal><D:href>/dav/principals/alice/</D:href></D:current-user-principal>",
        ),
      );
    }
    if (url.pathname === "/dav/principals/alice/") {
      return xml(
        row(
          url.pathname,
          "<C:calendar-home-set><D:href>/dav/calendars/alice/</D:href></C:calendar-home-set>",
        ),
      );
    }
    if (url.pathname === "/dav/calendars/alice/") {
      return xml(
        row(
          calendarId,
          "<D:resourcetype><D:collection/><C:calendar/></D:resourcetype><D:displayname>Personal</D:displayname>",
        ),
      );
    }
    assert(
      init?.method === "REPORT" && String(init.body).includes("<C:time-range"),
    );
    return xml(
      row(
        resource,
        `<D:getetag>${quoted}</D:getetag><C:calendar-data><![CDATA[${ics}]]></C:calendar-data>`,
      ),
      row(calendarId + "bad.ics", "<D:getetag>bad</D:getetag>"),
    );
  });
  const provider = caldav(
    { url: base + "/dav/", username: "alice", password: "app-password" },
    base,
    send,
  );
  const calendars = (await provider.calendars()).items;
  assert(
    calendars.length === 1 && calendars[0].id === calendarId &&
      calendars[0].name === "Personal",
  );
  const { items, warnings } = await provider.list(calendarId, range);
  const names = items.map((item) => item.title + "@" + item.start).sort();
  assert(
    names.join(",") ===
      "Moved@2026-04-01T09:00:00.000Z,Weekly@2026-03-22T08:00:00.000Z,Weekly@2026-03-29T07:00:00.000Z",
    names.join(","),
  );
  assert(
    items.every((item) => item.id.includes(".ics#") && item.readOnly) &&
      warnings.length === 1,
  );
});

Deno.test("CalDAV preserves other event fields and blocks stale writes, redirects and foreign paths", async () => {
  const saved = new Map<string, string>([[resource, standalone]]);
  let redirects = 0;
  const send = transport((target, init) => {
    const url = new URL(target);
    const headers = new Headers(init?.headers);
    const path = url.pathname;
    assert(init?.redirect === "manual" && url.origin === base);
    if (path === "/redirect") {
      redirects++;
      return new Response(null, {
        status: 302,
        headers: { Location: "https://somewhere.invalid/" },
      });
    }
    if (init?.method === "PUT") {
      const expected = path === resource ? quoted : "*";
      assert(
        headers.get(path === resource ? "If-Match" : "If-None-Match") ===
          expected,
      );
      if (path === resource) {
        assert(
          String(init.body).includes("DESCRIPTION:Retain this note") &&
            String(init.body).includes("SEQUENCE:1"),
        );
      } else if (saved.has(path)) return new Response(null, { status: 412 });
      saved.set(path, String(init.body));
      return new Response(null, { status: 204 });
    }
    if (init?.method === "DELETE") {
      assert(headers.get("If-Match") === quoted);
      saved.delete(path);
      return new Response(null, { status: 204 });
    }
    assert(init?.method === "GET");
    return new Response(saved.get(path), { headers: { ETag: quoted } });
  });
  const provider = caldav(
    { url: base + "/dav/", username: "alice", password: "secret" },
    base,
    send,
  );
  const event = await provider.get(calendarId, resource);
  assert(event.start === draft.start && event.allDay);
  await provider.create(calendarId, draft, key);
  await provider.create(calendarId, draft, key);
  await refuses(
    () => provider.create(calendarId, { ...draft, title: "reused-key" }, key),
    "conflict",
  );
  await refuses(
    () => provider.remove(calendarId, resource, '"stale"'),
    "conflict",
  );
  await provider.update(calendarId, resource, quoted, draft);
  assert((await provider.get(calendarId, resource)).title === draft.title);
  await provider.remove(calendarId, resource, quoted);
  assert(!saved.has(resource));
  await refuses(
    () => provider.get(calendarId, calendarId + "%2e%2e"),
    "invalid_request",
  );
  await refuses(
    () =>
      caldav(
        { url: "https://127.0.0.1/", username: "x", password: "y" },
        "https://127.0.0.1",
      ),
    "invalid_request",
  );
  await refuses(
    () =>
      caldav({
        url: "https://new.example.invalid/",
        username: "x",
        password: "y",
      }, base),
    "caldav_origin",
  );
  const credentials = {
    url: base + "/redirect",
    username: "alice",
    password: "secret",
  };
  const hints = [base, base + ",https://somewhere.invalid"];
  for (const allowlist of hints) {
    try {
      await caldav(credentials, allowlist, send).calendars();
      throw new Error("Expected redirect to be refused");
    } catch (error) {
      assert(
        error instanceof CalendarError && error.code === "caldav_redirect",
      );
      assert(
        error.message.includes("https://somewhere.invalid/") ===
          allowlist.includes("somewhere.invalid"),
      );
    }
  }
  assert(redirects === 2);
});

const icloud = "https://caldav.icloud.com";
const shardA = "https://p12-caldav.icloud.com";
const shardB = "https://p412-caldav.icloud.com";

function redirectTo(location: string, status = 302): Response {
  return new Response(null, { status, headers: { Location: location } });
}

Deno.test("iCloud routes discovery redirects and principal links to Apple shards with the original PROPFIND", async () => {
  const calls: string[] = [];
  let discoveryBody: BodyInit | null | undefined;
  const root = "/principal/home/";
  const team = root + "team/";
  const send = transport((target, init) => {
    const url = new URL(target);
    const headers = new Headers(init?.headers);
    const method = init?.method;
    calls.push(method + " " + url.href);
    assert(init?.redirect === "manual");
    assert(
      headers.get("authorization") === "Basic " + btoa("apple:app-password"),
    );
    if (method === "PROPFIND") {
      assert(
        typeof init?.body === "string" &&
          init.body.includes("<D:current-user-principal/>"),
      );
      if (url.href === icloud + "/") {
        assert(headers.get("depth") === "0");
        discoveryBody = init.body;
        return redirectTo(shardA + "/account/");
      }
      if (url.href === shardA + "/account/") {
        assert(init.body === discoveryBody && headers.get("depth") === "0");
        return xml(
          row(
            "/account/",
            `<D:current-user-principal><D:href>${shardB}/principal/user/</D:href></D:current-user-principal>`,
          ),
        );
      }
      if (url.href === shardB + "/principal/user/") {
        return xml(
          row(
            url.pathname,
            "<C:calendar-home-set><D:href>../home/</D:href></C:calendar-home-set>",
          ),
        );
      }
      assert(url.href === shardB + root && headers.get("depth") === "1");
      return xml(
        row(
          "team/",
          "<D:resourcetype><D:collection/><C:calendar/></D:resourcetype>",
        ),
      );
    }
    if (url.href === shardB + team && method === "REPORT") {
      return xml(
        row(
          "one.ics",
          `<D:getetag>${quoted}</D:getetag><C:calendar-data><![CDATA[${standalone}]]></C:calendar-data>`,
        ),
        row(
          shardA + team + "foreign.ics",
          `<D:getetag>${quoted}</D:getetag><C:calendar-data><![CDATA[${standalone}]]></C:calendar-data>`,
        ),
      );
    }
    if (url.href === shardB + team + "one.ics" && method === "GET") {
      return new Response(standalone, { headers: { ETag: quoted } });
    }
    assert(method === "PUT" && url.origin === shardB);
    return redirectTo(shardA + url.pathname, 307);
  });
  const provider = caldav(
    { url: icloud, username: "apple", password: "app-password" },
    icloud,
    send,
  );
  const [calendar] = (await provider.calendars()).items;
  assert(calendar.id === shardB + team);
  const { items, warnings } = await provider.list(calendar.id, range);
  assert(
    items.length === 1 && items[0].id === team + "one.ics" &&
      warnings.length === 1,
  );
  assert((await provider.get(calendar.id, items[0].id)).version === quoted);
  await refuses(
    () => provider.create(calendar.id, draft, key),
    "caldav_redirect",
  );
  assert(calls.length === 7 && calls.at(-1)?.startsWith("PUT " + shardB));
});

Deno.test("iCloud redirects cannot downgrade, escape the Apple realm, or change request method", async () => {
  for (
    const [location, code] of [
      ["http://p12-caldav.icloud.com/account/", 302],
      ["https://p12-caldav.icloud.com:8443/account/", 302],
      ["https://p12-caldav.icloud.com.evil.invalid/account/", 302],
      ["https://pabc-caldav.icloud.com/account/", 302],
      ["https://third-party.invalid/account/", 302],
      ["https://name:pass@p12-caldav.icloud.com/account/", 302],
      [shardA + "/account/?session=private", 302],
      [shardA + "/account/", 303],
    ] as const
  ) {
    let calls = 0;
    const provider = caldav(
      { url: icloud, username: "apple", password: "app-password" },
      icloud + ",https://third-party.invalid",
      transport((target) => {
        assert(new URL(target).origin === icloud);
        calls++;
        return redirectTo(location, code);
      }),
    );
    try {
      await provider.calendars();
      throw new Error("Expected iCloud redirect to be refused");
    } catch (error) {
      assert(
        error instanceof CalendarError && error.code === "caldav_redirect",
      );
      assert(!error.message.includes("third-party.invalid"));
    }
    assert(calls === 1);
  }

  let nonAppleCalls = 0;
  const strict = caldav(
    { url: base, username: "nextcloud", password: "app-password" },
    base + "," + icloud + "," + shardA,
    transport((target) => {
      assert(new URL(target).origin === base);
      nonAppleCalls++;
      return redirectTo(shardA + "/account/");
    }),
  );
  await refuses(() => strict.calendars(), "caldav_redirect");
  assert(nonAppleCalls === 1);
  await refuses(
    () =>
      caldav(
        { url: shardA, username: "apple", password: "app-password" },
        base,
      ),
    "caldav_origin",
  );
});

Deno.test("iCloud gates shard-family discovery on canonical opt-in and bounds redirect hops", async () => {
  const credentials = {
    url: shardA + "/account/",
    username: "apple",
    password: "app-password",
  };
  let requests = 0;
  const redirectChain = transport((target) => {
    assert(/^p\d+-caldav\.icloud\.com$/.test(new URL(target).hostname));
    requests++;
    return redirectTo(
      `https://p${requests + 20}-caldav.icloud.com/account/`,
      308,
    );
  });
  await refuses(
    () => caldav(credentials, shardA, redirectChain).calendars(),
    "caldav_redirect",
  );
  assert(requests === 1);
  requests = 0;
  await refuses(
    () => caldav(credentials, icloud, redirectChain).calendars(),
    "caldav_redirect",
  );
  assert(Number(requests) === 4);
});
