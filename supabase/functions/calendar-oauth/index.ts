import { returnResponse } from "../_shared/oauth-return.ts";
import { failure } from "../calendar-api/core.ts";
import { oauthName, receive } from "../calendar-api/oauth.ts";
import { openStore } from "../calendar-api/store.ts";

function page(status: number, title: string, copy: string, receipt?: string) {
  const body = [
    title,
    "",
    copy,
    ...(receipt
      ? [
        "",
        receipt,
        "",
        "Keep this code private. Close this page when you have copied it.",
      ]
      : []),
  ].join("\n");
  return new Response(body, {
    status,
    headers: {
      "Content-Type": "text/plain; charset=utf-8",
      "Cache-Control": "no-store",
      "Referrer-Policy": "no-referrer",
      "X-Content-Type-Options": "nosniff",
      "Content-Security-Policy":
        "default-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
    },
  });
}

export async function handleCallback(req: Request): Promise<Response> {
  if (req.method !== "GET") {
    return page(
      405,
      "Calendar authorization",
      "Open the authorization link from your calendar tab.",
    );
  }
  const { pathname, searchParams } = new URL(req.url);
  try {
    const provider = oauthName(pathname.split("/").at(-1));
    const { approved, receipt, returnPort } = await receive(
      await openStore(),
      provider,
      searchParams,
    );
    const redirect = returnResponse(
      returnPort,
      "calendar",
      provider,
      approved ? receipt : null,
      searchParams.get("state"),
    );
    if (redirect) return redirect;
    return approved
      ? page(
        200,
        "Confirm calendar connection",
        "Copy this code into the calendar tab where you started the connection.",
        receipt,
      )
      : page(
        200,
        "Calendar access declined",
        "You can close this page and try again from your calendar tab.",
      );
  } catch (error) {
    return page(
      failure(error).status,
      "Calendar authorization could not be completed",
      "Start a new connection from your calendar tab.",
    );
  }
}

if (import.meta.main) Deno.serve(handleCallback);
