// The sign-in page: a passkey, or the access token.
import { useRef, useState } from "react";
import { Icon } from "../icons.jsx";
import { ThemeToggle } from "../theme.jsx";
import { passkeysAvailable, signInWithPasskey } from "../passkey.js";

// The failure note is drawn by the sign-in card, so it stays when the card turns to the token.
function PasskeyButton({ onSignedIn, enrolled = true, onAskToken, setFailed }) {
  const go = async () => {
    if (!enrolled) {
      onAskToken();
      return;
    }
    setFailed(false);
    let ok = false;
    try {
      ok = await signInWithPasskey();
    } catch (cancelled) {
      ok = false;
    }
    if (ok) onSignedIn();
    else setFailed(true);
  };
  return (
    <div className="passkey-signin">
      <button type="button" className="primary-button"onClick={go}>
        <Icon name="passkey" size={20} />
        Sign in with a passkey
      </button>
    </div>
  );
}

export function TokenPrompt({ message, onToken, passkeys = false, known = false, onPasskey, blocker = null, unreachable = false, onRetry }) {
  const field = useRef(null);
  const [asking, setAsking] = useState(false);
  const [passkeyFailed, setPasskeyFailed] = useState(false);
  const usable = known && blocker === null && passkeysAvailable();
  const submit = () => {
    const typed = field.current.value.trim();
    field.current.value = "";
    if (typed !== "") {
      onToken(typed);
    }
  };
  return (
    <div className="signin-page">
    <div className="signin card">
      <span className="brand">
        <Icon name="logo" size={28} />
        Orq
      </span>
      <div className="signin-divider" role="separator" />
      {unreachable ? (
        <>
          <p role="alert" className="error-text">Can't reach orq. Check that this device is connected to Tailscale, then try again.</p>
          <button type="button" className="primary-button"onClick={onRetry}>
            Retry
          </button>
          <ThemeToggle />
        </>
      ) : (
      <>
      {usable && !asking && (
        <>
          <PasskeyButton onSignedIn={onPasskey} enrolled={passkeys} onAskToken={() => setAsking(true)} setFailed={setPasskeyFailed} />
          <button type="button" className="secondary-button token-instead" onClick={() => setAsking(true)}>
            Use the access token instead
          </button>
        </>
      )}
      {usable && passkeyFailed && <p role="alert" className="error-text">Could not sign in with a passkey.</p>}
      {blocker !== null && <p role="status">{blocker}</p>}
      {(!usable || asking) && (
        <>
          <p>Sign in with token: paste the access token printed by orq serve.</p>
          <label>
            Access token
            <input ref={field} type="password" autoComplete="off" spellCheck={false} aria-label="Access token" onKeyDown={(event) => event.key === "Enter" && submit()} />
          </label>
          <button type="button" className="primary-button"onClick={submit}>
            Sign in
          </button>
        </>
      )}
      <p role="alert" className="error-text">{message}</p>
      <div className="alternatives" />
      <ThemeToggle />
      </>
      )}
    </div>
    </div>
  );
}
