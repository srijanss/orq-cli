import { Icon } from "../icons.jsx";

// A settings card's title row: a line icon beside a bold title.
export function SettingsHead({ icon, children, action = null }) {
  if (action !== null) {
    return (
      <div className="settings-card-top">
        <SettingsHead icon={icon}>{children}</SettingsHead>
        {action}
      </div>
    );
  }
  return (
    <h2 className="settings-card-head">
      <Icon name={icon} size={18} />
      {children}
    </h2>
  );
}

// What a settings change says while it is sent and after a refusal, with Reload for a stale version.
export function SettingsNotes({ sending, sendingText = "Sending…", note, conflict, onReload }) {
  if (!sending && note === "" && !conflict) return null;
  return (
    <div className="settings-block settings-notes">
      {sending ? <span role="status">{sendingText}</span> : null}
      {note !== "" ? <span role="status" className="run-action-note error-text">{note}</span> : null}
      {conflict ? <button type="button" data-settings-reload onClick={onReload}>Reload</button> : null}
    </div>
  );
}
