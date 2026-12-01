import {
  failure,
  MailError,
  openStore,
  owner,
  readObject,
  runAction,
} from "./broker.ts";

export function makeHandler(init = openStore) {
  return async (req: Request): Promise<Response> => {
    const headers = new Headers({
      Vary: "Origin",
      "Cache-Control": "no-store",
      "X-Content-Type-Options": "nosniff",
    });
    try {
      const origin = req.headers.get("origin");
      if (origin !== null) {
        const allowed = (Deno.env.get("MAIL_OAUTH_PORTAL_ORIGINS") ?? "").split(
          ",",
        ).map((value) => value.trim());
        if (!allowed.includes(origin)) {
          throw new MailError(
            403,
            "invalid_origin",
            "This portal origin is not configured.",
          );
        }
        headers.set("Access-Control-Allow-Origin", origin);
        headers.set(
          "Access-Control-Allow-Headers",
          "authorization, apikey, content-type, x-client-info, x-region, x-sb-api-version",
        );
        headers.set("Access-Control-Allow-Methods", "POST, OPTIONS");
      }
      if (req.method === "OPTIONS") {
        return new Response(null, { status: 204, headers });
      }
      if (req.method !== "POST") {
        throw new MailError(
          405,
          "invalid_method",
          "Use POST for mail authorization requests.",
        );
      }
      const store = await init();
      const user = await owner(store, req);
      return Response.json(
        await runAction(
          store,
          user,
          await readObject(req.body, 8192),
          origin !== null,
        ),
        { headers },
      );
    } catch (error) {
      const result = failure(error);
      return Response.json({
        error: { code: result.code, message: result.message },
      }, { status: result.status, headers });
    }
  };
}
if (import.meta.main) Deno.serve(makeHandler());
