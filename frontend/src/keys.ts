// People's keys in the browser: passkeys and security keys (WebAuthn). The desktop asks for a
// touch where a change must be a person's (it answers `step_up_required` with what to sign); the
// browser has the key sign it, and the change is sent again with the signature. New keys are made
// here too. Binary values travel as lowercase hexadecimal.

/** What the desktop asks a key to sign. */
export interface StepUpAsked {
  nonce: string;
  challenge: string;
  rp_id: string;
  statement: string;
  allow: string[];
  who: string;
}

/** A touch, as the desktop takes it (`step_up`). */
export interface Touch {
  nonce: string;
  credential_id: string;
  authenticator_data: string;
  client_data: string;
  signature: string;
}

/** What the desktop gives to make a key with. */
export interface KeyOptions {
  nonce: string;
  challenge: string;
  rp_id: string;
  user: { id: string; name: string };
  algorithms: number[];
  exclude: string[];
}

/** A key the browser made, as the desktop takes it. */
export interface MadeKey {
  nonce: string;
  credential_id: string;
  public_key: string;
  alg: number;
  authenticator_data: string;
  client_data: string;
}

export function hex(buffer: ArrayBuffer | ArrayBufferView): string {
  const bytes = buffer instanceof ArrayBuffer ? new Uint8Array(buffer) : new Uint8Array(buffer.buffer, buffer.byteOffset, buffer.byteLength);
  return Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("");
}

export function unhex(text: string): Uint8Array<ArrayBuffer> {
  const out = new Uint8Array(text.length / 2);
  for (let i = 0; i < out.length; i++) out[i] = parseInt(text.slice(2 * i, 2 * i + 2), 16);
  return out;
}

/** A failure of the key or the browser, said for a person. */
export class KeyError extends Error {}

const TIMEOUT = 120_000;

/** Whether this page is in the window of the app (`tracegate-app`), not in a browser. */
export function inApp(): boolean {
  return typeof window !== "undefined" && (window as { __TRACEGATE_APP__?: boolean }).__TRACEGATE_APP__ === true;
}

function supported(): void {
  // The app's window has no passkeys: the same page, in the browser, has them (the app opens a
  // page of its own asked for in a new window in the browser, signed in).
  if (inApp()) {
    window.open(location.pathname + location.search + location.hash, "_blank");
    throw new KeyError(
      "Keys are touched in the browser, not in Tracegate's window: this page is opened there (if it is not, choose \"Open in the browser\" in Tracegate's tray menu). Do it again there. Nothing was changed.",
    );
  }
  // Keys belong to the desktop's own address: from another machine (`--remote`), nothing that
  // needs a touch can be done.
  if (typeof location !== "undefined" && location.hostname !== "localhost") {
    throw new KeyError(
      `A key is touched on the desktop's own machine only, at http://localhost: this page is at ${location.hostname}. Nothing was changed.`,
    );
  }
  if (typeof window === "undefined" || !window.PublicKeyCredential || !navigator.credentials) {
    throw new KeyError(
      "This browser cannot use passkeys or security keys here. Open Tracegate from its launcher, in a current browser, at http://localhost.",
    );
  }
}

function explain(e: unknown, what: string): never {
  const name = e instanceof DOMException ? e.name : "";
  if (name === "NotAllowedError" || name === "AbortError")
    throw new KeyError(`The key was not touched, or the browser's prompt was closed: ${what}.`);
  if (name === "InvalidStateError") throw new KeyError("This key is registered already.");
  if (name === "SecurityError")
    throw new KeyError("The browser refused passkeys on this page: open Tracegate from its launcher, at http://localhost.");
  throw new KeyError(`The key could not be used (${e instanceof Error ? e.message : String(e)}): ${what}.`);
}

// While the browser waits for a touch, a prompt says whose key and what for.
type Listener = (asked: StepUpAsked | null) => void;
const listeners = new Set<Listener>();
export function onTouchAsked(listener: Listener): () => void {
  listeners.add(listener);
  return () => void listeners.delete(listener);
}
function shown(asked: StepUpAsked | null) {
  for (const l of listeners) l(asked);
}

/** Has a key sign what the desktop asked for. */
export async function touchKey(asked: StepUpAsked): Promise<Touch> {
  supported();
  shown(asked);
  try {
    const credential = (await navigator.credentials.get({
      publicKey: {
        challenge: unhex(asked.challenge),
        rpId: asked.rp_id,
        allowCredentials: asked.allow.map((id) => ({ type: "public-key" as const, id: unhex(id) })),
        userVerification: "preferred",
        timeout: TIMEOUT,
      },
    })) as PublicKeyCredential | null;
    if (!credential) throw new KeyError("No key answered: nothing was changed.");
    const response = credential.response as AuthenticatorAssertionResponse;
    return {
      nonce: asked.nonce,
      credential_id: hex(credential.rawId),
      authenticator_data: hex(response.authenticatorData),
      client_data: hex(response.clientDataJSON),
      signature: hex(response.signature),
    };
  } catch (e) {
    if (e instanceof KeyError) throw e;
    explain(e, "nothing was changed");
  } finally {
    shown(null);
  }
}

/** Has the browser make a new key, for the options the desktop gave. */
export async function makeKey(options: KeyOptions): Promise<MadeKey> {
  supported();
  try {
    const credential = (await navigator.credentials.create({
      publicKey: {
        challenge: unhex(options.challenge),
        rp: { id: options.rp_id, name: "Tracegate" },
        user: { id: unhex(options.user.id), name: options.user.name, displayName: options.user.name },
        pubKeyCredParams: options.algorithms.map((alg) => ({ type: "public-key" as const, alg })),
        excludeCredentials: options.exclude.map((id) => ({ type: "public-key" as const, id: unhex(id) })),
        attestation: "none",
        authenticatorSelection: { userVerification: "preferred", residentKey: "discouraged" },
        timeout: TIMEOUT,
      },
    })) as PublicKeyCredential | null;
    if (!credential) throw new KeyError("No key was made.");
    const response = credential.response as AuthenticatorAttestationResponse;
    const publicKey = response.getPublicKey();
    if (!publicKey) throw new KeyError("This key uses a kind of signature Tracegate does not take (it takes ES256, EdDSA and RS256).");
    return {
      nonce: options.nonce,
      credential_id: hex(credential.rawId),
      public_key: hex(publicKey),
      alg: response.getPublicKeyAlgorithm(),
      authenticator_data: hex(response.getAuthenticatorData()),
      client_data: hex(response.clientDataJSON),
    };
  } catch (e) {
    if (e instanceof KeyError) throw e;
    explain(e, "no key was added");
  }
}
