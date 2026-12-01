type Resource = "calendar" | "mail";
type Provider = "google" | "microsoft";
const releaseApp = 0;
const debugApp = -1;

function loopbackPort(value: unknown): value is number {
  return typeof value === "number" && Number.isInteger(value) &&
    value >= 1024 && value <= 65535;
}

/** Keep the build-specific app destination with the grant until the callback. */
export function parseReturnPort(value: unknown): number | null {
  if (value === undefined) return null;
  if (typeof value === "object" && value !== null && !Array.isArray(value)) {
    const { kind, port } = value as Record<string, unknown>;
    const keys = Object.keys(value);
    if (keys.length === 1 && keys.includes("kind")) {
      if (kind === "app") return releaseApp;
      if (kind === "app-debug") return debugApp;
    }
    if (
      kind === "loopback" && keys.length === 2 && keys.includes("kind") &&
      keys.includes("port") && loopbackPort(port)
    ) return port;
  }
  throw new TypeError("Invalid OAuth return destination.");
}

/** Use the stored grant port. A null receipt signals an initiated denial. */
export function returnResponse(
  port: number | null,
  resource: Resource,
  provider: Provider,
  receipt: string | null,
  attempt: string | null,
): Response | null {
  if (port === null) return null;
  if (port !== releaseApp && port !== debugApp && !loopbackPort(port)) {
    throw new TypeError("Invalid OAuth return port.");
  }
  if (
    (resource !== "calendar" && resource !== "mail") ||
    (provider !== "google" && provider !== "microsoft") ||
    (typeof attempt !== "string" || !/^[A-Za-z0-9_-]{43}$/.test(attempt)) ||
    (receipt !== null &&
      (typeof receipt !== "string" || !/^[A-Za-z0-9_-]{43}$/.test(receipt)))
  ) {
    throw new TypeError("Invalid OAuth return parameters.");
  }
  const target = new URL(
    loopbackPort(port)
      ? `http://127.0.0.1:${port}/nimbra/oauth/complete`
      : (port === releaseApp ? "nimbrafork" : "nimbrafork-debug") +
        "://oauth/complete",
  );
  target.searchParams.set("resource", resource);
  target.searchParams.set("provider", provider);
  target.searchParams.set("attempt", attempt);
  if (receipt === null) target.searchParams.set("cancelled", "1");
  else target.searchParams.set("receipt", receipt);
  return new Response(null, {
    status: 303,
    headers: {
      "Location": target.href,
      "Cache-Control": "no-store",
      "Referrer-Policy": "no-referrer",
    },
  });
}
