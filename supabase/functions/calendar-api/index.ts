import { parseReturnPort } from "../_shared/oauth-return.ts";
import { oauthAvailability } from "../_shared/oauth-registration.ts";
import { caldav } from "./caldav.ts";
import { cloud } from "./cloud.ts";
import {
  type Adapter,
  boundedText,
  CalendarError,
  etag,
  failure,
  invalid,
  parseDraft,
  parseRange,
  record,
  string,
  uuid,
} from "./core.ts";
import { access, begin, finish, oauthName, opaque } from "./oauth.ts";
import { digest } from "./secrets.ts";
import {
  accountFields,
  type DavCredentials,
  getAccount,
  openCredentials,
  openStore,
  owner,
  saveAccount,
  type Store,
  stored,
} from "./store.ts";

const caldavAllowlist = () => Deno.env.get("CALENDAR_CALDAV_ORIGINS") ?? "";

function cors(req: Request): Headers {
  const headers = new Headers({ Vary: "Origin", "Cache-Control": "no-store" });
  const origin = req.headers.get("origin");
  if (origin === null) return headers;
  const origins = (Deno.env.get("CALENDAR_PORTAL_ORIGINS") ?? "").split(",")
    .map((value) => value.trim());
  if (!origins.includes(origin)) {
    throw new CalendarError(
      403,
      "invalid_origin",
      "This origin is not configured for the calendar.",
    );
  }
  headers.set("Access-Control-Allow-Origin", origin);
  headers.set(
    "Access-Control-Allow-Headers",
    "authorization, apikey, content-type, x-client-info, x-region, x-sb-api-version",
  );
  headers.set("Access-Control-Allow-Methods", "POST, OPTIONS");
  return headers;
}

export async function runAction(
  store: Store,
  user: string,
  data: Record<string, unknown>,
  readOnly = false,
) {
  const action = data.action;
  if (
    readOnly && action !== "accounts.list" && action !== "calendars.list" &&
    action !== "events.list" &&
    action !== "events.get"
  ) invalid("This endpoint only reads calendar data.");
  switch (action) {
    case "accounts.list":
      return {
        oauthAvailable: oauthAvailability("calendar"),
        items: stored(
          await store.db.from("calendar_accounts").select(accountFields).eq(
            "user_id",
            user,
          ).order("label"),
        ),
      };
    case "oauth.begin": {
      if (!opaque(data.proof)) {
        invalid("Start the connection again from this tab.");
      }
      let returnPort;
      try {
        returnPort = parseReturnPort(data.returnTo);
      } catch {
        invalid("Invalid OAuth return destination.");
      }
      return await begin(
        store,
        user,
        oauthName(data.provider),
        data.proof,
        returnPort,
      );
    }
    case "oauth.finish": {
      if (!opaque(data.proof) || !opaque(data.receipt)) {
        invalid("Enter the confirmation code shown by the provider flow.");
      }
      return { account: await finish(store, user, data.receipt, data.proof) };
    }
    case "caldav.connect": {
      const credentials = {
        url: string(data.url, 2048, "CalDAV URL"),
        username: string(data.username, 512, "username"),
        password: string(data.password, 1024, "app password"),
      };
      const { items } = await caldav(credentials, caldavAllowlist())
        .calendars();
      if (!items.length) {
        invalid(
          "No event calendars were found. Enter the final calendar or calendar-home URL.",
        );
      }
      credentials.url = new URL(credentials.url).href;
      const subject = await digest(
        JSON.stringify([credentials.url, credentials.username]),
      );
      const label = string(data.label ?? "", 100, "label", true).trim() ||
        new URL(credentials.url).hostname;
      return {
        account: await saveAccount(
          store,
          user,
          "caldav",
          subject,
          label,
          credentials,
          null,
        ),
      };
    }
    case "accounts.disconnect": {
      stored(
        await store.db.from("calendar_accounts").delete().eq("user_id", user)
          .eq("id", uuid(data.accountId)),
      );
      return { ok: true };
    }
    case "calendars.list":
    case "events.list":
    case "events.get":
    case "events.create":
    case "events.update":
    case "events.delete":
      break;
    default:
      invalid("Unknown calendar action.");
  }

  const account = await getAccount(store, user, uuid(data.accountId));
  const calendar = action === "calendars.list"
    ? undefined
    : await store.secrets.verifyReference(
      account.id,
      string(data.calendarId, 2400, "calendar"),
    );
  const call = async (provider: Adapter) => {
    switch (action) {
      case "calendars.list": {
        const { items, warnings } = await provider.calendars();
        return {
          items: await Promise.all(items.map(async (calendar) => ({
            ...calendar,
            id: await store.secrets.reference(account.id, calendar.id),
          }))),
          warnings,
        };
      }
      case "events.list":
        return await provider.list(calendar!, parseRange(data.range));
      case "events.get": {
        const id = string(data.eventId, 2400, "event");
        if (account.provider === "caldav" && id.includes("#")) {
          const { items, warnings } = await provider.list(
            calendar!,
            parseRange(data.range),
          );
          const event = items.find((item) => item.id === id);
          if (!event && warnings.length) {
            throw new CalendarError(
              502,
              "incomplete_list",
              "The provider listing was incomplete. Try a narrower range.",
            );
          }
          if (!event) {
            throw new CalendarError(
              404,
              "not_found",
              "This event no longer exists in the chosen range.",
            );
          }
          return { event };
        }
        return { event: await provider.get(calendar!, id) };
      }
      case "events.create":
        await provider.create(
          calendar!,
          parseDraft(data.event),
          uuid(data.requestId),
        );
        return { ok: true };
      case "events.update":
      case "events.delete": {
        const id = string(data.eventId, 2400, "event");
        const version = etag(data.version);
        if (!version) {
          invalid("Reload the event to obtain its current version.");
        }
        if (action === "events.update") {
          await provider.update(calendar!, id, version, parseDraft(data.event));
        } else await provider.remove(calendar!, id, version);
        return { ok: true };
      }
    }
  };

  if (account.provider === "caldav") {
    return await call(
      caldav(
        await openCredentials<DavCredentials>(store.secrets, account),
        caldavAllowlist(),
      ),
    );
  }
  const token = await access(store, account);
  try {
    return await call(cloud(account.provider, token));
  } catch (error) {
    // A provider 401 rejects the request before mutation. Conflict and network
    // errors are surfaced to the caller rather than replaying writes.
    if (!(error instanceof CalendarError) || error.code !== "reconnect") {
      throw error;
    }
    return await call(
      cloud(account.provider, await access(store, account, true)),
    );
  }
}

export function makeHandler(init = openStore) {
  return async (req: Request): Promise<Response> => {
    let headers = new Headers({ "Cache-Control": "no-store", Vary: "Origin" });
    try {
      headers = cors(req);
      const parts = new URL(req.url).pathname.split("/").filter(Boolean);
      const readOnly = parts.slice(-2).join("/") === "calendar-api/read";
      if (!readOnly && parts.at(-1) !== "calendar-api") {
        throw new CalendarError(
          404,
          "not_found",
          "Calendar route was not found.",
        );
      }
      if (req.method === "OPTIONS") {
        return new Response(null, { status: 204, headers });
      }
      if (req.method !== "POST") {
        throw new CalendarError(
          405,
          "invalid_method",
          "Use POST for calendar requests.",
        );
      }
      const store = await init();
      const user = await owner(store, req);
      let body: unknown;
      try {
        body = JSON.parse(await boundedText(new Response(req.body), 16_384));
      } catch (error) {
        if (error instanceof CalendarError) throw error;
        invalid("Send a valid JSON calendar request.");
      }
      const result = await runAction(store, user, record(body), readOnly);
      return Response.json(result, { headers });
    } catch (error) {
      const { status, code, message } = failure(error);
      return Response.json({ code, message }, { status, headers });
    }
  };
}

if (import.meta.main) Deno.serve(makeHandler());
