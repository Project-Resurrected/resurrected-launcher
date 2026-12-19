import { useApi } from "../api/context";
import { AccountControl } from "./AccountControl";

export interface TitleBarProps {
  settingsOpen: boolean;
  onOpenSettings: () => void;
}

/** Seamless title bar: a drag region plus the compact account/Settings menu and minimise/close
 *  floating top-right. There is no maximise: the window has a fixed maximum size, like the Riot
 *  Client (issue 135). */
export function TitleBar({ settingsOpen, onOpenSettings }: TitleBarProps) {
  const api = useApi();
  return (
    <header className="titlebar">
      <div className="window-controls">
        <button type="button" className="win" aria-label="Minimise" onClick={() => void api.minimizeWindow()}>
          <span aria-hidden="true">–</span>
        </button>
        <button type="button" className="win close" aria-label="Close" onClick={() => void api.closeWindow()}>
          <span aria-hidden="true">✕</span>
        </button>
      </div>
      <AccountControl settingsOpen={settingsOpen} onOpenSettings={onOpenSettings} />
      <div
        className="drag"
        data-testid="drag-region"
        onMouseDown={(e) => {
          if (e.button === 0 && e.detail === 1) void api.startWindowDrag();
        }}
      />
    </header>
  );
}
