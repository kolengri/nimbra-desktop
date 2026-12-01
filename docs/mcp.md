# Nimbra for local assistants

On macOS and Windows, run the fork's Nimbra executable with `--mcp` as a local stdio server. Keep the desktop app open in the same operating system profile. The stdio process passes requests to that app over a private Unix socket on macOS or a user-restricted Windows named pipe.

A Codex MCP server entry can look like this:

```toml
[mcp_servers.nimbra]
command = "/Applications/Nimbra.app/Contents/MacOS/nimbra"
args = ["--mcp"]
```

On Windows use the full path to a launchable `Nimbra.exe`. To test from a source build, use the absolute path to the Cargo-built binary. In other MCP clients, set the same executable and argument for a local stdio server.

## Grant and revoke access

1. Open a connected mail account in Nimbra. Ask the assistant to call `request_access` and show you the pairing code.
2. In Nimbra choose **Nimbra → Assistant Access** on macOS, or press **Ctrl+Alt+Shift+M** in the mail window on Windows.
3. Compare the code and check the account address in the dialog before choosing **Allow Access**. Only the matching assistant session can use the grant.

Pairing codes expire after two minutes. A grant covers one account for at most one hour. Switching accounts, signing out, disconnecting through **Assistant Access**, or quitting the app ends access. An orderly shutdown of the stdio process releases its grant. If the assistant ends unexpectedly, use **Disconnect** before pairing another session.

## What the assistant can do

| Tool | Behavior |
| --- | --- |
| `request_access` | Starts a pairing request or reports that this session is already approved. |
| `search_mail` | Searches the approved account's encrypted local index, including indexed message content. Search terms stay local. Completeness depends on Nimbra's sync progress and retention settings. |
| `read_mail` | Returns plain text and limited header and attachment metadata for an indexed thread. Use the thread ID from search and follow `next_offset` to read more messages. Nimbra can fetch uncached thread bodies from the account's own mail provider. |
| `prepare_mail_draft` | Stages one proposal in memory. Open **Assistant Access → Open Draft** to review and edit it in the native composer. Save or send through the normal composer controls. |

Draft proposals accept a subject, a plain-text body and optional lists of bare To, Cc and Bcc addresses. Limits are 25 addresses per field, a 512-byte subject and a 16 KiB body with up to 400 lines. The composer opens a fresh, unsaved message with the proposed fields. Subsequent human edits use Nimbra's usual draft behavior.

## Calendar access and proposals

1. Sign in to **Account and calendars** and select the account and calendar you want to share.
2. Ask the assistant to call `request_calendar_access`. Expand **Assistant calendar access** and choose **Check assistant access**.
3. Compare the pairing code, choose **Approve selected calendar**, and confirm the calendar, provider account, and workspace login in the native dialog.

The calendar grant covers that account and calendar for up to one hour. It follows refreshes of the same workspace login. Signing out, replacing that login, or disconnecting the assistant clears its calendar grant. The workspace holds the credentials in its origin-scoped encrypted store.

| Tool | Behavior |
| --- | --- |
| `search_events` | Finds events in the approved calendar during an RFC 3339 interval of up to 92 days. An optional query matches titles and locations locally. |
| `read_event` | Reads an event by ID in the approved calendar. For recurring CalDAV occurrences, pass the original search interval as `from` and `to`. |
| `prepare_event` | Stages a create, update or delete proposal for review. Updates and deletes require the exact event ID and version from a read. |

For a proposal choose **Check assistant access → Review proposal**. The calendar review shows the proposed fields and, for edits or deletes, checks the current provider event and version. The final **Confirm** button applies the change through the calendar workspace. You can dismiss the review or discard the staged proposal. A timed proposal uses RFC 3339 instants. An all-day proposal uses `YYYY-MM-DD` dates with an exclusive end date.

The MCP calendar client uses the calendar service's read-only route. Calendar mutations originate from the workspace's confirmation control.

Nimbra delivers results to the local MCP client over stdio. The assistant client controls what it does with those results, including whether it sends them to a model provider. Only grant access to an assistant you trust with the selected account's mail.

## Protocol

The process supports newline-delimited JSON-RPC over stdio, MCP initialization and version negotiation, and `tools/list` and `tools/call`. Tool results use text content for compatibility with supported MCP revisions. [MCP stdio transport](https://modelcontextprotocol.io/specification/2025-11-25/basic/transports).
