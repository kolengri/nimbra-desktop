import { CalendarError } from "./core.ts";

const bytes = new TextEncoder();
const decode = new TextDecoder();

export function b64(value: Uint8Array): string {
  return btoa(String.fromCharCode(...value)).replaceAll("+", "-").replaceAll(
    "/",
    "_",
  ).replace(/=+$/, "");
}

function unb64(value: string): Uint8Array<ArrayBuffer> {
  return Uint8Array.from(
    atob(value.replaceAll("-", "+").replaceAll("_", "/")),
    (char) => char.charCodeAt(0),
  );
}

export function randomToken(): string {
  return b64(crypto.getRandomValues(new Uint8Array(32)));
}

export async function digest(value: string): Promise<string> {
  return b64(
    new Uint8Array(await crypto.subtle.digest("SHA-256", bytes.encode(value))),
  );
}

export async function makeSecrets(encodedKey: string) {
  const raw = unb64(encodedKey);
  if (raw.length !== 32) {
    throw new Error("CALENDAR_ENCRYPTION_KEY must be 32 bytes.");
  }
  const material = await crypto.subtle.importKey("raw", raw, "HKDF", false, [
    "deriveKey",
  ]);
  const derive = (info: string) => ({
    name: "HKDF",
    hash: "SHA-256",
    salt: bytes.encode("calendar-v1"),
    info: bytes.encode(info),
  });
  const [aes, mac] = await Promise.all([
    crypto.subtle.deriveKey(
      derive("credentials"),
      material,
      { name: "AES-GCM", length: 256 },
      false,
      ["encrypt", "decrypt"],
    ),
    crypto.subtle.deriveKey(
      derive("calendar-reference"),
      material,
      { name: "HMAC", hash: "SHA-256" },
      false,
      ["sign", "verify"],
    ),
  ]);
  return {
    async seal(value: unknown, binding: string): Promise<string> {
      const iv = crypto.getRandomValues(new Uint8Array(12));
      const cipher = await crypto.subtle.encrypt(
        { name: "AES-GCM", iv, additionalData: bytes.encode(binding) },
        aes,
        bytes.encode(JSON.stringify(value)),
      );
      return `v1.${b64(iv)}.${b64(new Uint8Array(cipher))}`;
    },
    async open<T>(value: string, binding: string): Promise<T> {
      const [version, iv, cipher, extra] = value.split(".");
      if (version !== "v1" || !iv || !cipher || extra) {
        throw new Error("Invalid encrypted value.");
      }
      const plaintext = await crypto.subtle.decrypt(
        {
          name: "AES-GCM",
          iv: unb64(iv),
          additionalData: bytes.encode(binding),
        },
        aes,
        unb64(cipher),
      );
      return JSON.parse(decode.decode(plaintext)) as T;
    },
    async reference(account: string, value: string): Promise<string> {
      const signature = await crypto.subtle.sign(
        "HMAC",
        mac,
        bytes.encode(JSON.stringify([account, value])),
      );
      return `${b64(new Uint8Array(signature))}.${value}`;
    },
    async verifyReference(account: string, ref: string): Promise<string> {
      const signature = ref.slice(0, 43);
      const value = ref.slice(44);
      if (
        ref[43] !== "." || !value || !/^[\w-]{43}$/.test(signature) ||
        !await crypto.subtle.verify(
          "HMAC",
          mac,
          unb64(signature),
          bytes.encode(JSON.stringify([account, value])),
        )
      ) {
        throw new CalendarError(
          400,
          "invalid_calendar",
          "Choose a calendar from this account.",
        );
      }
      return value;
    },
  };
}

export type Secrets = Awaited<ReturnType<typeof makeSecrets>>;
