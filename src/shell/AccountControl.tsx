import { useAccount } from "../account/account";
import { Spinner } from "../ui/pending";

const PERSON = (
  <svg className="person" viewBox="0 0 24 24" aria-hidden="true" focusable="false">
    <circle cx="12" cy="8" r="4" />
    <path d="M4 21c0-4.4 3.6-7 8-7s8 2.6 8 7" />
  </svg>
);

/**
 * The optional Project account, above Settings (#328). Hidden when this build has no account
 * service, so shipped builds without one look as before. Always one row tall.
 */
export function AccountControl() {
  const { status, busy, signIn, cancelSignIn, signOut } = useAccount();
  if (!status || status.state === "unavailable") return null;

  if (busy === "signing_in" || busy === "cancelling" || status.state === "signing_in") {
    const cancelling = busy === "cancelling";
    return (
      <div className="account">
        <span className="account-state" role="status">
          <Spinner />
          {cancelling ? "Cancelling…" : "Finish in browser"}
        </span>
        <button
          type="button"
          className="account-action"
          aria-label="Cancel sign-in"
          aria-disabled={cancelling || undefined}
          onClick={() => !cancelling && void cancelSignIn()}
        >
          Cancel
        </button>
      </div>
    );
  }
  if (busy === "signing_out") {
    return (
      <div className="account">
        <span className="account-state" role="status">
          <Spinner />
          Signing out…
        </span>
      </div>
    );
  }
  if (status.state === "signed_in") {
    return (
      <div className="account">
        <span className="account-state">
          {PERSON}
          Signed in
        </span>
        <button type="button" className="account-action" onClick={() => void signOut()}>
          Sign out
        </button>
      </div>
    );
  }
  return (
    <button type="button" className="item account account-sign-in" onClick={() => void signIn()}>
      {PERSON}
      Sign in
    </button>
  );
}
