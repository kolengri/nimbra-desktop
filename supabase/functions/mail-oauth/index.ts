import { failure, openStore, providerOf, receive } from "../mail-api/broker.ts";
import { returnResponse } from "../_shared/oauth-return.ts";

function page(status: number, body: string) {
  return new Response(body, {
    status,
    headers: {
      "Content-Type": "text/plain; charset=utf-8",
      "Cache-Control": "no-store",
      "Referrer-Policy": "no-referrer",
      "X-Content-Type-Options": "nosniff",
      "Content-Security-Policy": "default-src 'none'; frame-ancestors 'none'",
    },
  });
}
export function makeCallback(init = openStore) {
  return async (req: Request): Promise<Response> => {
    if (req.method !== "GET") {
      return page(405, "Open the mailbox authorization link from Nimbra.");
    }
    try {
      const { pathname, searchParams } = new URL(req.url);
      const provider = providerOf(pathname.split("/").at(-1));
      const result = await receive(await init(), provider, searchParams);
      const redirect = returnResponse(
        result.returnPort,
        "mail",
        provider,
        result.receipt,
        searchParams.get("state"),
      );
      if (redirect) return redirect;
      return page(
        200,
        result.receipt
          ? `Copy this code into the Nimbra window where you started the connection.\n\n${result.receipt}\n\nKeep this code private.`
          : "Mail access was declined. You can close this page.",
      );
    } catch (error) {
      return page(
        failure(error).status,
        "Mailbox authorization could not be completed. Start a new connection from Nimbra.",
      );
    }
  };
}
if (import.meta.main) Deno.serve(makeCallback());
