# Remote approval

While you are away from the computer, Haze sends your agents' requests to your phone. You answer them there, and the agent gets the answer as if you had picked it in the terminal.

- **Permission requests** from Claude Code and Codex: **Allow**, **Deny**, or **Deny with a reason** (the agent reads the reason).
- **Agents waiting for you in another way**: a question with options, a plan to approve, or Gemini CLI and OpenCode, which have no permission hook. The phone shows the end of the terminal. Press a key (`1`, `2`, `3`, `Enter`, `Esc`, `↑`, `↓`), tap one of the named options, or type a reply into the terminal.
- **Agents that finish** (optional): the end of the terminal, with a box to type the next prompt.

The phone is reached through **Telegram**, through **Haze's own web app** over Tailscale, or through both at once.

- [Compare Telegram and the web app](#compare-telegram-and-the-web-app)
- [How it works](#how-it-works)
- [Before you start](#before-you-start)
- [Set up Telegram](#set-up-telegram)
- [Set up the web app](#set-up-the-web-app)
- [Settings](#settings)
- [Using it](#using-it)
- [Privacy and security](#privacy-and-security)
- [Troubleshooting](#troubleshooting)

## Compare Telegram and the web app

| Feature | Telegram | Web app over Tailscale |
|---|---|---|
| Setup and pairing | Create a bot and pair one private chat. No VPN required. | Install Tailscale on both devices and enable HTTPS. Pair multiple devices, each with its own QR code or pairing code. |
| Allow, deny, or give a reason | Tap buttons in the chat and reply to the bot to give a reason. | Use the request card. **Allow** and **Deny** also appear on supported push notifications. |
| Answer agent questions or review plans | Tap named options or terminal keys. Reply to the message to type text. | Tap named options or terminal keys. Type text in the request card. |
| Notify when an agent finishes and send a follow-up | Reply to the completion message with the next prompt. | Open the completion card and use **Next prompt…**. |
| List running agents and their states | Send `/list` for a snapshot. | Open the **Agents** list for an automatically refreshed view. |
| Open and control an agent's terminal on demand | Terminal actions are tied to an agent message. | With *Include commands and terminal output* on, open an agent's terminal from the **Agents** list whenever you need it. |
| Set away or back | Send `/away` or `/back`. | Tap **I'm Away** or **I'm Back**. |
| Phone notifications | Telegram app notifications. | Web Push with browser permission. On iOS/iPadOS 16.4 or later, add Haze to the Home Screen to enable them. |
| Data path | Bot messages go through Telegram's cloud and lack end-to-end encryption. [Telegram Privacy Policy](https://www.telegram.org/privacy#3-3-1-cloud-chats) | App traffic uses HTTPS within your tailnet. Notification content is end-to-end encrypted through Web Push. [Tailscale Serve](https://tailscale.com/docs/features/tailscale-serve), [Web Push encryption](https://www.rfc-editor.org/info/rfc8291/) |

> [!WARNING]
> **Prefer the web app over Tailscale for sensitive projects.** With *Include commands and terminal output* on by default, Telegram messages can include commands, file names, and terminal output that may reveal secrets. Turn that setting off to limit what Haze sends through Telegram. Agent names, folders, and terminal tab names can still appear in messages. With both channels enabled, Haze can still send messages through Telegram.

## How it works

```
Claude Code / Codex                     Haze remote bridge                 Your phone
  PermissionRequest hook ──socket──▶  (haze --remote-bridge)  ──▶  Telegram bot  /  web app + Web Push
          ▲                                  │      ▲                        │
          └──── allow / deny ◀───────────────┘      └──── buttons, keys, replies
                                                     │
                                             PTY host (terminals): keys and text typed in,
                                             agent states (waiting, done) read out
```

- A small background process, the **remote bridge** (`haze --remote-bridge`), does the sending. Like the terminals' PTY host, it is separate from the Haze window: closing, restarting or updating Haze does not stop it. It stops by itself when remote approval is turned off, and restarts when the Haze executable is updated.
- The **permission hooks** that Haze installs for Claude Code and Codex ask the bridge and wait for its answer (up to an hour). If nothing should go to the phone, they return at once and the agent asks in the terminal as usual.
- The bridge also follows the PTY host's agent states, so it knows when an agent in a Haze terminal is waiting or done, and it can type keys and text into that terminal.
- Telegram is **polled**, and the web app is served on `127.0.0.1` and published by Tailscale: the computer opens no port to the internet.

## Before you start

1. **Haze with the AI Agents hooks installed.** Open Settings (`Ctrl+Alt+S`) → **AI Agents** and install (or update) the hooks for Claude Code and Codex. Remote approval of permission requests needs them; the page says when they are outdated. **Update them again after updating Haze.**
2. **Run your agents in Haze terminals.** Keys, replies and "waiting"/"done" messages work only for agents in a Haze terminal. A Claude Code or Codex permission request from outside Haze can still be allowed or denied.
3. **A phone with one of:**
   - **Telegram** (any platform), or
   - **Tailscale** on both the computer and the phone, for the web app. iPhone and iPad need iOS / iPadOS 16.4 or later for notifications.
4. **Idle detection** for *When Away*: built in on macOS and Windows. On Linux, install `xprintidle` (`sudo apt install xprintidle`, `sudo dnf install xprintidle`, …); without it Haze cannot tell that you are idle, and only *I'm Away* or `/away` count.

## Set up Telegram

Telegram is the quickest to set up and works on any phone, with no VPN.

### 1. Create a bot

1. In Haze, open **Settings → Remote**. In the **Telegram bot** card, press **Open @BotFather** (or search for `@BotFather` in Telegram).
2. Send `/newbot` to @BotFather, choose a display name, then a username ending in `bot` (for example `my_haze_bot`).
3. @BotFather replies with a **token** like `123456789:AAH…`. Copy it.

The bot is yours alone. Do not share the token: anyone with it can act as the bot.

### 2. Connect it to Haze

1. Paste the token into the **Telegram bot** card and press **Connect**. Haze checks the token with Telegram and shows the bot's `@name`, tagged *Not paired*.
2. Turn on **Send to my phone** (further down the page), so the bridge starts and listens to the bot.

### 3. Pair your chat

1. Press **Open in Telegram**. It opens the bot with a one-time code; press **Start** in Telegram. (Or send `/start <code>` to the bot yourself; the code is shown under the button.)
2. The bot answers *✅ Paired with Haze*, and the card shows *Paired with \<your name\>*.

Only that one private chat is listened to from then on; messages from anyone else are ignored. Group chats cannot be paired.

### 4. Test it

Press **Send Test** in the card. A test message should arrive in Telegram within a few seconds.

### Managing the bot

| Button | Does |
|---|---|
| **Send Test** | Sends a test message to the paired chat. |
| **Unpair** | Forgets the chat and shows a new pairing link (the bot is kept). |
| **Change Bot** | Enter another bot's token. |
| **Remove** | Forgets the bot and the chat. |

## Set up the web app

The web app is a page for your phone served by Haze itself: a list of requests with their buttons, every agent in a Haze terminal with its screen, keys and a reply box, an *I'm Away* button, and push notifications. Nothing passes through another company's server except the encrypted push notification itself.

### Option A: with Tailscale (recommended)

1. **Install Tailscale** on the computer and log in. If it is missing, the **Web app** card shows **Get Tailscale**.
2. In the [Tailscale admin console](https://login.tailscale.com/admin/dns), turn on **MagicDNS** and **HTTPS Certificates** (DNS page).
3. **Install Tailscale on the phone** and log in to the same tailnet.
4. In Haze, **Settings → Remote → Web app**, press **Set Up with Tailscale**. Haze runs:

   ```sh
   tailscale serve --bg --https=443 http://127.0.0.1:47621
   ```

   which puts the app on `https://<computer>.<tailnet>.ts.net`, reachable only from devices on your tailnet. The setting is kept by Tailscale across restarts.
5. If Tailscale needs a feature turned on first (for example *Serve is not enabled on your tailnet*), Haze shows the message with an **Open Link** button to the right page of the admin console. Turn it on there and press **Set Up with Tailscale** again.

The card then shows **On** and the address, `https://….ts.net → 127.0.0.1:47621`.

### Option B: another HTTPS address

Any reverse proxy or tunnel that gives an **HTTPS** address your phone can reach works (Caddy, nginx, Cloudflare Tunnel, ngrok…). HTTPS is required: browsers allow notifications only on secure pages.

1. Press **Use Another HTTPS Address…**.
2. Enter the public address (`https://haze.example.com`) and the local port (47621 by default, 1024–65535).
3. Point your proxy or tunnel at `http://127.0.0.1:<port>`, then press **Turn On**.

Keep in mind that, unlike Tailscale, a public tunnel makes the page reachable by anyone who knows the address. Only paired devices can see or do anything, but the pairing code is then the only barrier for 10 minutes.

### Pair a phone

1. In the **Web app** card, press **Pair a Phone**. Haze shows a QR code and an 8-letter code, valid for **10 minutes** and for **one device**.
2. On **Android** (or a desktop browser): scan the QR code with the camera, or open the address and type the code. Give the device a name and press **Pair**.
3. On **iPhone and iPad**: open the address in Safari, tap **Share → Add to Home Screen**, then open **Haze** from the Home Screen and pair from there. A page added to the Home Screen keeps its own sign-in, so pairing in Safari first does not carry over, and iOS only gives notifications to Home Screen apps.
4. When the app asks, tap **Get notifications** and allow them.

Each paired device is listed in the card with *Notifications on* or *No notifications* and the date it was paired. **Remove** unpairs it; on the phone, **Unpair this device** at the bottom of the page does the same. Pair as many devices as you like, one code each.

To stop the web app, press **Turn Off** (paired devices are kept for when it is turned on again). Haze does not undo `tailscale serve`; run `tailscale serve reset` if you want to.

## Settings

All in **Settings → Remote**.

| Setting | Default | Meaning |
|---|---|---|
| **Send to my phone** | Off | Turns remote approval on. Below it, a status line says what Haze sees right now (at the computer, away, out of Haze for N min, requests waiting on the phone, a Telegram error…). |
| **I'm Away / I'm Back** | | Says you are away now, without waiting to be idle. Ends by itself when you use the computer again (a minute or more later), or with **I'm Back** / `/back`. Shown with *When Away*. |
| **When** | When Away | **When Away**: only while you are away. **Always**: every request goes to the phone, and the terminal asks only once the phone has not answered in time. |
| **Away means** | Not Using the Computer | **Not Using the Computer**: no keyboard or mouse input in any app. **Not Using Haze**: Haze is not the app in front (or is closed), or there is no input at all. |
| **Away after (minutes)** | 5 | How long idle (or out of Haze) counts as away. 1–240. |
| **Wait for an answer (minutes)** | 30 | After this, the agent asks in the terminal. The phone can still answer with keys. 1–55. |
| **Tell me when an agent finishes** | On | Also sends a message when an agent ends its turn, with the end of its terminal; reply to give it the next prompt. |
| **Include commands and terminal output** | On | Off sends only which agent needs you and where (folder, tab): no command, file name, code or terminal text leaves the computer. |

### Choosing *When*

- **When Away** suits working at the desk most of the day: nothing reaches the phone while you are there, and when you come back, a request still open on the phone **is handed back** to the terminal, so you answer it there.
- **Always** suits running agents unattended: every permission request goes to the phone first. If the phone does not answer within *Wait for an answer*, the agent falls back to its own prompt in the terminal; the phone then gets a *waiting* message and can still answer it with keys.

If no phone can be reached (Telegram not paired and no web device paired, or the web app is the only channel and no device has notifications on and none has the page open), a request is not held at all: the agent asks in the terminal at once.

## Using it

### Permission requests

A message (Telegram) or a card and notification (web app) shows the agent, the folder and terminal tab, and, with *Include commands* on, the command or file it wants to touch:

- **✅ Allow**: the agent goes on.
- **⛔ Deny**: the agent gets *Denied from the phone.*
- **💬 Deny with a reason**: in Telegram, reply to the bot's question with the reason; in the web app, type it in the *Deny with a reason…* box. The agent gets *Denied from the phone: \<reason\>* and usually changes course.

Once answered (anywhere: phone, another device, or the terminal after a hand-back), the message is updated with the outcome and its buttons go away. On Android and desktop browsers, the notification itself has **Allow** and **Deny** buttons.

### Questions, plans and other waits

When Claude Code asks a question (`AskUserQuestion`) or a plan to approve (`ExitPlanMode`), or Gemini CLI or OpenCode wait for you, the phone shows the question and its options as **named buttons**, plus the end of the terminal and keys to move and confirm (`↑`, `↓`, `Enter`, `Esc`). After a key press the terminal screen on the phone is redrawn, so you see where the selection is.

To type text instead (a free-form answer, *Other*, or a new prompt):

- **Telegram**: *reply* to the agent's message (swipe it, or long-press → Reply). The text is typed into the terminal, followed by `Enter`.
- **Web app**: use the *Type into the terminal…* or *Next prompt…* box under the card.

### Agents that finish

With *Tell me when an agent finishes* on, a finished turn sends the end of the terminal. Reply to it (Telegram) or use *Next prompt…* (web app) to send the next prompt, so the agent keeps working while you are away.

### Telegram commands

| Command | Does |
|---|---|
| `/away` | Send everything to the phone from now on, until `/back` or you use the computer again. |
| `/back` | You are at the computer: requests stay in the terminal. |
| `/status` | What Haze sees: away or not, idle time, requests waiting on you, whether Haze is running. |
| `/list` | The agents in Haze terminals and their state. |

Any other message shows the help.

### The web app's Agents list

Below the requests, the web app lists every agent in a Haze terminal with a coloured dot (blue working, yellow waiting, green done, red error). Open one to see its screen, press keys or type into its terminal, even when it has not asked for anything. The **I'm Away / I'm Back** button in the header works like the one in Settings.

## Privacy and security

- **What leaves the computer**: which agent needs you, the folder and terminal tab, and, unless *Include commands and terminal output* is off, the command or file and the end of the terminal (up to its last 30 lines, cut to fit a Telegram message).
  - Through **Telegram**, this passes Telegram's servers, like any Telegram message.
  - The **web app's** notifications pass Apple's, Google's or Mozilla's push service, end-to-end encrypted (Web Push with VAPID); everything else goes straight from the computer to the phone over your tailnet.
- **Who can answer**: only the one paired Telegram chat, and only paired web devices. A web device holds a random token; Haze keeps only its SHA-256 hash.
- **Where settings live**: `~/.haze/remote.json`, readable by you only. It holds the settings, the bot token, the web app's push keys and the paired devices. Prompts and transcripts are never stored.
- Turning **Send to my phone** off stops the bridge and nothing is sent; the pairing is kept for next time.

## Troubleshooting

**Nothing arrives on the phone.**
- Check the status line under **Send to my phone**. *Waiting for a phone to be paired* means no channel is ready yet; *At the computer: requests stay in the terminal* means you are not counted as away (use **I'm Away** to try it now, or set **When** to **Always**).
- Press **Send Test** (Telegram).
- Update the hooks in **Settings → AI Agents**: hooks installed by an older Haze do not ask the bridge, or wait too briefly.
- For the web app, check that the device shows *Notifications on*. Without notifications it gets requests only while the page is open.

**"Cannot reach Telegram: …"** in the status line. The bridge could not poll Telegram (no network, a proxy, or the token was revoked in @BotFather). It retries by itself and the message clears when it recovers. If the token was revoked, use **Change Bot**.

**"This is not the code Haze shows."** in Telegram. The pairing code changed (after **Unpair**, for example). Press **Open in Telegram** again in Settings.

**Set Up with Tailscale fails.**
- *Tailscale is not installed*: install it. Haze looks for `tailscale` on `PATH` and in the usual install places (`/Applications/Tailscale.app`, Homebrew, `C:\Program Files\Tailscale`).
- A message with **Open Link**: a feature (Serve, HTTPS certificates) must be enabled for this machine in the admin console. Open the link, enable it, then try again.
- *did not finish*: Tailscale waited for something for 30 seconds; run `tailscale serve --bg --https=443 http://127.0.0.1:47621` in a terminal to see what it asks.

**The page opens on the phone but pairing fails.** The code is valid for 10 minutes and one device: press **Pair a Phone** again for a new one. On iPhone, pair from the Home Screen app, not in Safari.

**No notifications on iPhone.** iOS 16.4 or later, opened from the Home Screen (not Safari), and notifications allowed for Haze in iOS Settings → Notifications.

**A key press does nothing.** Keys go to the terminal of that agent, which must still be open in Haze (the PTY host must be running). If the agent was restarted in another tab, use the new card.

**Requests come back to the terminal by themselves.** With *When Away*, using the computer again (or, with *Not Using Haze*, switching back to Haze) hands open requests back. That is by design; set **When** to **Always** to keep them on the phone.

**Linux: "idle time is unknown on this system".** Install `xprintidle`, or use **I'm Away** / `/away`.
