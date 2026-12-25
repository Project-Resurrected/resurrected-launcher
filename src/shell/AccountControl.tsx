import { useEffect, useId, useRef, useState, type ReactNode } from "react";
import { useAccount } from "../account/account";
import { SettingsDot } from "../selfupdate/SettingsDot";
import { arrowKeys } from "../ui/focus";
import { useExitGhost } from "../ui/motion";
import { Spinner } from "../ui/pending";

const PERSON = (
  <svg className="account-icon" viewBox="0 0 24 24" aria-hidden="true" focusable="false">
    <circle cx="12" cy="8" r="4" />
    <path d="M4 21c0-4.4 3.6-7 8-7s8 2.6 8 7" />
  </svg>
);

const COG = (
  <svg className="account-icon gear" viewBox="0 0 24 24" aria-hidden="true" focusable="false">
    <path d="M10.3 3.2a1.8 1.8 0 0 1 3.4 0l.3 1a1.8 1.8 0 0 0 2.5 1l1-.4a1.8 1.8 0 0 1 2.3 2.4l-.5 1a1.8 1.8 0 0 0 1 2.4l1 .4a1.8 1.8 0 0 1 0 3.3l-1 .4a1.8 1.8 0 0 0-1 2.4l.5 1a1.8 1.8 0 0 1-2.4 2.3l-1-.4a1.8 1.8 0 0 0-2.4 1l-.3 1a1.8 1.8 0 0 1-3.4 0l-.3-1a1.8 1.8 0 0 0-2.4-1l-1 .4a1.8 1.8 0 0 1-2.4-2.3l.5-1a1.8 1.8 0 0 0-1-2.4l-1-.4a1.8 1.8 0 0 1 0-3.3l1-.4a1.8 1.8 0 0 0 1-2.4l-.5-1a1.8 1.8 0 0 1 2.4-2.4l1 .5a1.8 1.8 0 0 0 2.4-1z" />
    <circle cx="12" cy="12.6" r="3.2" />
  </svg>
);

const CHEVRON = (
  <svg className="account-chevron" viewBox="0 0 16 16" aria-hidden="true" focusable="false">
    <path d="M4 6l4 4 4-4" />
  </svg>
);

const SIGN_OUT = (
  <svg className="account-icon" viewBox="0 0 24 24" aria-hidden="true" focusable="false">
    <path d="M9 21H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h4" />
    <path d="M16 17l5-5-5-5M21 12H9" />
  </svg>
);

interface AccountMenuItem {
  id: string;
  label: string;
  icon?: ReactNode;
  dot?: boolean;
  divider?: boolean;
  disabled?: boolean;
  disabledReason?: string;
  onSelect: () => void;
}

export interface AccountControlProps {
  settingsOpen: boolean;
  onOpenSettings: () => void;
}

const ITEM = "[role=menuitem]";

// Mirrors native `shown_name` (#375): bidi, line-break and control characters disqualify a name;
// invisible or filler characters alone leave nothing to show.
const BANNED = /[\p{Cc}\u200E\u200F\u2028-\u202E\u2066-\u2069]/u;
const INVISIBLE = /^(?:[\s\u00AD\u115F\u1160\u180E\u200B-\u200D\u2060-\u2064\u2800\u3164\uFEFF\uFFA0]|\u034F)*$/u;

/** The signed-in label: the account's display name when usable, else "Signed in". Never `account_id`. */
export function signedInLabel(status: { account_id: string; display_name?: string }): string {
  const name = status.display_name?.trim() ?? "";
  const usable =
    [...name].length >= 1 &&
    [...name].length <= 32 &&
    !BANNED.test(name) &&
    !INVISIBLE.test(name) &&
    name !== status.account_id;
  return usable ? name : "Signed in";
}

/**
 * Single top-right account and Settings menu in the launcher header row below window controls (#363).
 * - Signed in: shows the Discord display name, else a neutral "Signed in" label (never account_id), and menu affordance; Settings and Sign out live inside.
 * - Signed out / signing in: compact menu keeping Sign in / Cancel sign-in and Settings reachable.
 * - Unavailable (no account service): a gear that opens Settings, named on hover and focus, with no misleading account label.
 */
export function AccountControl({ settingsOpen, onOpenSettings }: AccountControlProps) {
  const { status, busy, signIn, cancelSignIn, signOut } = useAccount();
  const [open, setOpen] = useState(false);
  const focusEdge = useRef<"first" | "last">("first");
  const trigger = useRef<HTMLButtonElement>(null);
  const list = useRef<HTMLDivElement>(null);
  const triggerId = useId();
  const menuId = useId();
  const hasAccount = Boolean(status && status.state !== "unavailable");

  useExitGhost(list, open && hasAccount);

  useEffect(() => {
    if (!open || !hasAccount) return;
    const items = list.current?.querySelectorAll<HTMLElement>(ITEM);
    if (!items?.length) return;
    (focusEdge.current === "last" ? items[items.length - 1] : items[0]).focus();
  }, [open, hasAccount]);

  useEffect(() => {
    if (!open || !hasAccount) return;
    const away = (e: MouseEvent) => {
      const t = e.target as Node;
      if (!list.current?.contains(t) && !trigger.current?.contains(t)) setOpen(false);
    };
    document.addEventListener("mousedown", away);
    return () => document.removeEventListener("mousedown", away);
  }, [open, hasAccount]);

  // `ring`: keyboard close restores a visible focus ring; pointer selection avoids a lingering ring.
  const close = (refocus: boolean, ring = true) => {
    setOpen(false);
    if (refocus) trigger.current?.focus({ focusVisible: ring });
  };

  if (status === null) {
    // Reserve the trigger footprint during the initial local status read to avoid a layout jump.
    return (
      <div className="account-menu-wrap account-menu-loading" aria-hidden="true">
        <span className="account-menu-trigger">
          {PERSON}
          <span className="account-name">Account</span>
          {CHEVRON}
        </span>
      </div>
    );
  }

  if (!hasAccount) {
    return (
      <div className="account-menu-wrap">
        <button
          type="button"
          className="account-menu-trigger settings-gear"
          aria-haspopup="dialog"
          aria-expanded={settingsOpen}
          onClick={onOpenSettings}
        >
          {COG}
          <span className="gear-name">Settings</span>
          <SettingsDot />
        </button>
      </div>
    );
  }

  const waiting = busy === "signing_in" || busy === "cancelling" || status!.state === "signing_in";
  const cancelling = busy === "cancelling";
  const signingOut = busy === "signing_out";

  let triggerContent: ReactNode;
  let items: AccountMenuItem[];

  if (waiting) {
    triggerContent = (
      <>
        <Spinner />
        <span className="account-name">{cancelling ? "Cancelling…" : "Signing in…"}</span>
      </>
    );
    items = [
      {
        id: "cancel-sign-in",
        label: "Cancel sign-in",
        disabled: cancelling,
        disabledReason: cancelling ? "Cancelling…" : "Finish in browser",
        onSelect: () => {
          if (!cancelling) void cancelSignIn();
        },
      },
      {
        id: "settings",
        label: "Settings",
        icon: COG,
        dot: true,
        divider: true,
        onSelect: onOpenSettings,
      },
    ];
  } else if (signingOut) {
    triggerContent = (
      <>
        <Spinner />
        <span className="account-name">Signing out…</span>
      </>
    );
    items = [
      {
        id: "settings",
        label: "Settings",
        icon: COG,
        dot: true,
        onSelect: onOpenSettings,
      },
      {
        id: "sign-out",
        label: "Sign out",
        icon: SIGN_OUT,
        divider: true,
        disabled: true,
        disabledReason: "Signing out…",
        onSelect: () => {},
      },
    ];
  } else if (status!.state === "signed_in") {
    triggerContent = (
      <>
        {PERSON}
        <span className="account-name">{signedInLabel(status!)}</span>
      </>
    );
    items = [
      {
        id: "settings",
        label: "Settings",
        icon: COG,
        dot: true,
        onSelect: onOpenSettings,
      },
      {
        id: "sign-out",
        label: "Sign out",
        icon: SIGN_OUT,
        divider: true,
        onSelect: () => void signOut(),
      },
    ];
  } else {
    triggerContent = (
      <>
        {PERSON}
        <span className="account-name">Account</span>
      </>
    );
    items = [
      {
        id: "sign-in",
        label: "Sign in",
        icon: PERSON,
        onSelect: () => void signIn(),
      },
      {
        id: "settings",
        label: "Settings",
        icon: COG,
        dot: true,
        divider: true,
        onSelect: onOpenSettings,
      },
    ];
  }

  return (
    <div className="account-menu-wrap">
      <button
        ref={trigger}
        id={triggerId}
        type="button"
        className="account-menu-trigger"
        aria-haspopup="menu"
        aria-expanded={open}
        aria-controls={open ? menuId : undefined}
        onClick={() => {
          focusEdge.current = "first";
          setOpen((o) => !o);
        }}
        onKeyDown={(e) => {
          if (e.key === "ArrowDown" || e.key === "ArrowUp") {
            e.preventDefault();
            focusEdge.current = e.key === "ArrowUp" ? "last" : "first";
            setOpen(true);
          }
        }}
      >
        {triggerContent}
        <SettingsDot />
        {CHEVRON}
      </button>
      {open && (
        <div
          ref={list}
          id={menuId}
          className="menu account-menu"
          role="menu"
          aria-labelledby={triggerId}
          onKeyDown={(e) => {
            if (e.key === "Escape") {
              e.stopPropagation();
              close(true);
            } else if (e.key === "Tab") {
              close(false);
            } else {
              arrowKeys(ITEM, "vertical")(e);
            }
          }}
        >
          {items.map((item) => {
            const blocked = Boolean(item.disabled);
            return (
              <div key={item.id} role="none">
                {item.divider && <hr />}
                <button
                  type="button"
                  role="menuitem"
                  tabIndex={-1}
                  aria-disabled={blocked || undefined}
                  aria-describedby={item.disabledReason ? `${menuId}-why-${item.id}` : undefined}
                  onClick={(e) => {
                    if (blocked) return;
                    // detail is 0 for Enter or Space, the click count for a pointer.
                    close(true, e.detail === 0);
                    item.onSelect();
                  }}
                >
                  <span className="account-menu-item-row">
                    {item.icon}
                    <span>{item.label}</span>
                    {item.dot && <SettingsDot />}
                  </span>
                  {item.disabledReason && (
                    <span id={`${menuId}-why-${item.id}`} className="why">
                      {item.disabledReason}
                    </span>
                  )}
                </button>
              </div>
            );
          })}
        </div>
      )}
    </div>
  );
}
