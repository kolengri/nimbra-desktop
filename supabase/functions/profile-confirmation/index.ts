// Supabase Auth validates the email link before redirecting the browser here.
Deno.serve(() =>
  new Response("Return to Nimbra. If the confirmation screen is open, the app will finish signing you in automatically.", {
    headers: {
      "Content-Type": "text/plain; charset=utf-8",
      "Cache-Control": "no-store",
      "Referrer-Policy": "no-referrer",
      "X-Content-Type-Options": "nosniff",
    },
  })
);
