type Resource = "calendar" | "mail";
type Provider = "google" | "microsoft";

// Keep the public availability check and the grant's configuration in sync.
export function oauthRegistration(resource: Resource, provider: Provider) {
  const prefix = resource.toUpperCase();
  const key = prefix + "_" + provider.toUpperCase();
  const id = Deno.env.get(key + "_CLIENT_ID");
  const secret = Deno.env.get(key + "_CLIENT_SECRET");
  const base = Deno.env.get(prefix + "_OAUTH_CALLBACK_URL");
  if (!id?.trim() || !secret?.trim() || !base || !URL.canParse(base)) {
    return null;
  }
  const callback = new URL(base);
  if (
    callback.protocol !== "https:" || callback.username || callback.password ||
    callback.search || callback.hash
  ) return null;
  callback.pathname = callback.pathname.replace(/\/$/, "") + "/" + provider;
  return { id, secret, redirect: callback.href };
}

export function oauthAvailability(resource: Resource) {
  return {
    google: oauthRegistration(resource, "google") !== null,
    microsoft: oauthRegistration(resource, "microsoft") !== null,
  };
}
