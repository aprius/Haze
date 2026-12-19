// Settings → Remote: agents' permission requests (and agents that need you or finish) go to your phone while you are away, by Telegram or Haze's own web app.
import { openUrl } from "@tauri-apps/plugin-opener";
import { useCallback, useEffect, useState } from "react";
import { api, errorMessage, type RemoteSettings, type RemoteState } from "../lib/ipc";
import { toast } from "./Overlays";
import { PageHeader, SwitchRow } from "./SettingsDialog";

function NumberInput({ value, min, max, onChange }: { value: number; min: number; max: number; onChange: (n: number) => void }) {
  const [text, setText] = useState(String(value));
  useEffect(() => setText(String(value)), [value]);
  const commit = () => {
    const n = Math.round(Number(text));
    if (Number.isFinite(n) && n >= min && n <= max) {
      if (n !== value) onChange(n);
    } else setText(String(value));
  };
  return (
    <input
      className="modal-input remote-minutes"
      inputMode="numeric"
      value={text}
      onChange={(e) => setText(e.target.value)}
      onBlur={commit}
      onKeyDown={(e) => e.key === "Enter" && commit()}
    />
  );
}

function TelegramCard({ state, apply }: { state: RemoteState; apply: (f: () => Promise<RemoteState>) => Promise<boolean> }) {
  const [token, setToken] = useState("");
  const [editing, setEditing] = useState(false);
  const connect = async () => {
    if (await apply(() => api.remoteTelegramToken(token))) {
      setToken("");
      setEditing(false);
    }
  };
  if (!state.tokenSet || editing) {
    return (
      <div className="settings-card">
        <div>
          <b>Telegram bot</b>
        </div>
        <div className="muted small">
          In Telegram, open @BotFather, send <code>/newbot</code>, pick a name, and paste the token it gives here. The bot is yours: only the chat you pair with it is listened to.
        </div>
        <div className="git-login-token">
          <input
            className="modal-input"
            type="password"
            placeholder="123456789:AA…"
            value={token}
            autoFocus={editing}
            onChange={(e) => setToken(e.target.value)}
            onKeyDown={(e) => e.key === "Enter" && token.trim() && void connect()}
          />
          <button className="btn small primary" disabled={!token.trim()} onClick={() => void connect()}>
            Connect
          </button>
          {editing && (
            <button className="btn small" onClick={() => setEditing(false)}>
              Cancel
            </button>
          )}
        </div>
        <div>
          <button className="btn small" onClick={() => void openUrl("https://t.me/BotFather")}>
            Open @BotFather
          </button>
        </div>
      </div>
    );
  }
  return (
    <div className="settings-card">
      <div className="settings-agent-head">
        <b>Telegram</b>
        <span className="muted">@{state.bot}</span>
        <span className={"tag" + (state.paired ? "" : " off")}>{state.paired ? `Paired with ${state.pairedUser ?? "you"}` : "Not paired"}</span>
        <span className="run-spacer" />
        {state.paired && (
          <button className="btn small" onClick={() => api.remoteTest().then(() => toast("Sent. Check Telegram."), (e) => toast(errorMessage(e), "error"))}>
            Send Test
          </button>
        )}
        {state.paired && (
          <button className="btn small" onClick={() => void apply(() => api.remoteUnpair(false))}>
            Unpair
          </button>
        )}
        <button className="btn small" onClick={() => setEditing(true)}>
          Change Bot
        </button>
        <button className="btn small" onClick={() => void apply(() => api.remoteUnpair(true))}>
          Remove
        </button>
      </div>
      {!state.paired && state.pairLink && (
        <>
          <div className="muted small">
            Open the bot on your phone and press Start (or send <code>/start {state.pairCode}</code> to @{state.bot}). The first chat to send this code is paired.
          </div>
          <div>
            <button className="btn small primary" onClick={() => void openUrl(state.pairLink!)}>
              Open in Telegram
            </button>
          </div>
          <div className="muted small settings-path">{state.pairLink}</div>
        </>
      )}
    </div>
  );
}

function WebCard({ state, apply }: { state: RemoteState; apply: (f: () => Promise<RemoteState>) => Promise<boolean> }) {
  const web = state.web;
  const [custom, setCustom] = useState(false);
  const [url, setUrl] = useState(web.url ?? "");
  const [port, setPort] = useState(web.port);
  useEffect(() => setUrl(web.url ?? ""), [web.url]);
  const svg = web.pairQr ? "data:image/svg+xml;base64," + btoa(web.pairQr) : null;
  return (
    <div className="settings-card">
      <div className="settings-agent-head">
        <b>Web app</b>
        <span className={"tag" + (web.enabled ? "" : " off")}>{web.enabled ? "On" : "Off"}</span>
        <span className="run-spacer" />
        {web.enabled && (
          <>
            <button className="btn small primary" onClick={() => void apply(api.remoteWebPair)}>
              Pair a Phone
            </button>
            <button className="btn small" onClick={() => void apply(() => api.remoteWebSet(false, web.port, web.url))}>
              Turn Off
            </button>
          </>
        )}
      </div>
      <div className="muted small">
        A page for your phone with buttons, the agents' terminals and notifications, served by this computer and reached over Tailscale: nothing goes through another company's server, and pushes are end-to-end encrypted. Free, for iPhone (iOS 16.4+, from the Home Screen) and Android.
      </div>
      {!web.enabled && !custom && (
        <div className="row-gap">
          {web.tailscale ? (
            <button className="btn small primary" onClick={() => void apply(api.remoteWebTailscale)}>
              Set Up with Tailscale
            </button>
          ) : (
            <button className="btn small primary" onClick={() => void openUrl("https://tailscale.com/download")}>
              Get Tailscale
            </button>
          )}
          <button className="btn small" onClick={() => setCustom(true)}>
            Use Another HTTPS Address…
          </button>
        </div>
      )}
      {!web.enabled && web.tailscale && !custom && (
        <div className="muted small">
          Runs <code>tailscale serve</code> for this computer's tailnet address. Turn on MagicDNS and HTTPS certificates in Tailscale's admin console, and install Tailscale on the phone too.
        </div>
      )}
      {!web.enabled && custom && (
        <>
          <div className="muted small">
            Haze serves the app on http://127.0.0.1:{port}. Put it on an HTTPS address your phone reaches (a reverse proxy or tunnel) and enter that address.
          </div>
          <div className="git-login-token">
            <input className="modal-input" placeholder="https://haze.example.com" value={url} onChange={(e) => setUrl(e.target.value)} />
            <NumberInput value={port} min={1024} max={65535} onChange={setPort} />
            <button className="btn small primary" disabled={!url.trim()} onClick={() => void apply(() => api.remoteWebSet(true, port, url))}>
              Turn On
            </button>
            <button className="btn small" onClick={() => setCustom(false)}>
              Cancel
            </button>
          </div>
        </>
      )}
      {web.enabled && web.url && (
        <div className="muted small settings-path" title={web.url}>
          {web.url} → 127.0.0.1:{web.port}
        </div>
      )}
      {web.enabled && web.pairLink && (
        <div className="remote-pair">
          {svg && <img src={svg} alt="QR code to pair a phone" width={168} height={168} />}
          <div className="settings-row-text">
            <div>Scan it with the phone's camera, or open {web.url} on the phone and type</div>
            <div className="remote-code">{web.pairCode}</div>
            <div className="muted small">Valid for 10 minutes, for one device. On iPhone, add the page to the Home Screen first and pair from there.</div>
          </div>
        </div>
      )}
      {web.devices.map((d) => (
        <div key={d.id} className="settings-agent-head">
          <span>{d.name}</span>
          <span className={"tag" + (d.push ? "" : " off")}>{d.push ? "Notifications on" : "No notifications"}</span>
          <span className="muted small">paired {new Date(d.created).toLocaleDateString()}</span>
          <span className="run-spacer" />
          <button className="btn small" onClick={() => void apply(() => api.remoteWebRemoveDevice(d.id))}>
            Remove
          </button>
        </div>
      ))}
    </div>
  );
}

function presence(state: RemoteState): string {
  const b = state.bridge;
  if (!state.settings.enabled) return "Off.";
  if (!state.paired && !(state.web.enabled && state.web.devices.length)) return "Waiting for a phone to be paired.";
  if (!b) return "The bridge is not running; it starts with the next request.";
  if (b.lastError) return `Cannot reach Telegram: ${b.lastError}`;
  const pending = b.pending ? ` ${b.pending} request${b.pending > 1 ? "s" : ""} waiting on the phone.` : "";
  if (b.active) return `Sending to your phone now.${pending}`;
  if (state.settings.when === "always") return `Every request goes to your phone.${pending}`;
  if (state.settings.presence === "haze") {
    const out = b.outOfHazeSecs ?? 0;
    return out > 0
      ? `Out of Haze for ${Math.floor(out / 60)} min: requests go to your phone after ${state.settings.idleMinutes} min.${pending}`
      : `Using Haze: requests stay in the terminal.${pending}`;
  }
  if (b.idleSecs == null) return "At the computer (idle time is unknown on this system: use I'm Away, or /away in Telegram).";
  return `At the computer: requests stay in the terminal.${pending}`;
}

export function RemoteSection() {
  const [state, setState] = useState<RemoteState | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const refresh = useCallback(() => api.remoteState().then(setState, (e) => setError(errorMessage(e))), []);
  useEffect(() => {
    void refresh();
    // Pairing happens in Telegram; presence changes with idle time.
    const t = window.setInterval(() => void refresh(), 2000);
    return () => window.clearInterval(t);
  }, [refresh]);
  const apply = async (f: () => Promise<RemoteState>) => {
    setBusy(true);
    try {
      setState(await f());
      setError(null);
      return true;
    } catch (e) {
      setError(errorMessage(e));
      return false;
    } finally {
      setBusy(false);
    }
  };
  const set = (patch: Partial<RemoteSettings>) => state && void apply(() => api.remoteSetSettings({ ...state.settings, ...patch }));
  const s = state?.settings;
  return (
    <>
      <PageHeader
        title="Remote"
        desc="When Claude Code or Codex asks for permission while you are away, allow or deny it from your phone (Telegram, Haze's web app, or both). Agents that wait for an answer or finish are sent too: press a key or reply to type into their terminal. Needs the AI Agents hooks (update them if they say so)."
      />
      {state && <TelegramCard state={state} apply={apply} />}
      {state && <WebCard state={state} apply={apply} />}
      {state && s && (
        <>
          <div className="settings-card">
            <SwitchRow label="Send to my phone" desc={presence(state)} checked={s.enabled} onChange={(on) => set({ enabled: on })} />
            {s.enabled && s.when === "away" && (
              <div className="settings-row static">
                <div className="settings-row-text">
                  <div>{state.away ? "You said you are away" : "Away now"}</div>
                  <div className="muted small">Sends everything to the phone until you are back at the computer (or send /back).</div>
                </div>
                <button className="btn small" disabled={busy} onClick={() => void apply(() => api.remoteSetAway(!state.away))}>
                  {state.away ? "I'm Back" : "I'm Away"}
                </button>
              </div>
            )}
          </div>
          <div className="settings-card">
            <div className="settings-row static">
              <div className="settings-row-text">
                <div>When</div>
                <div className="muted small">
                  {s.when === "away"
                    ? "While you are away: idle for a while, or said so. Coming back hands an open request to the terminal."
                    : "Every request: the terminal does not ask until the phone answers or the wait runs out."}
                </div>
              </div>
              <div className="seg">
                {(["away", "always"] as const).map((w) => (
                  <button key={w} className={"seg-btn" + (s.when === w ? " on" : "")} onClick={() => set({ when: w })}>
                    {w === "away" ? "When Away" : "Always"}
                  </button>
                ))}
              </div>
            </div>
            {s.when === "away" && (
              <div className="settings-row static">
                <div className="settings-row-text">
                  <div>Away means</div>
                  <div className="muted small">
                    {s.presence === "haze"
                      ? "Haze is not the app in front (or is closed), or there is no input on the computer. Coming back to Haze hands an open request to the terminal."
                      : "No keyboard or mouse input on the computer, in any app."}
                  </div>
                </div>
                <div className="seg">
                  {(["computer", "haze"] as const).map((p) => (
                    <button key={p} className={"seg-btn" + (s.presence === p ? " on" : "")} onClick={() => set({ presence: p })}>
                      {p === "computer" ? "Not Using the Computer" : "Not Using Haze"}
                    </button>
                  ))}
                </div>
              </div>
            )}
            {s.when === "away" && (
              <div className="settings-row static">
                <div className="settings-row-text">
                  <div>Away after (minutes)</div>
                  <div className="muted small">{s.presence === "haze" ? "Out of Haze, or with no input, for this long." : "No keyboard or mouse input for this long."}</div>
                </div>
                <NumberInput value={s.idleMinutes} min={1} max={240} onChange={(n) => set({ idleMinutes: n })} />
              </div>
            )}
            <div className="settings-row static">
              <div className="settings-row-text">
                <div>Wait for an answer (minutes)</div>
                <div className="muted small">Then the agent asks in the terminal, and the phone can still answer with keys.</div>
              </div>
              <NumberInput value={s.waitMinutes} min={1} max={55} onChange={(n) => set({ waitMinutes: n })} />
            </div>
          </div>
          <div className="settings-card">
            <SwitchRow
              label="Tell me when an agent finishes"
              desc="With the end of its terminal; reply to give it the next prompt."
              checked={s.notifyDone}
              onChange={(on) => set({ notifyDone: on })}
            />
            <SwitchRow
              label="Include commands and terminal output"
              desc="Off sends only which agent needs you and in which folder, so no code or command leaves the computer."
              checked={s.details}
              onChange={(on) => set({ details: on })}
            />
          </div>
        </>
      )}
      {error && (
        <div className="modal-error">
          {error}
          {/https:\/\/\S+/.test(error) && (
            <div>
              <button className="btn small" onClick={() => void openUrl(error.match(/https:\/\/\S+/)![0])}>
                Open Link
              </button>
            </div>
          )}
        </div>
      )}
    </>
  );
}
