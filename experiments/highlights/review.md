# Reviewing a saved package

This is a text rendering of the proposed controls in the disposable Linux
test. It uses the passive host. No worker, installation, activation or
change to the app. Only the library copy can be removed.

| What the person opens | Show | Available decisions |
|---|---|---|
| Saved attachment | Poster and device, incoming name, publisher key, component size, full package SHA-256 and requested rights. If installed, show both copies and compare publisher keys. | Dismiss |
| Installed copy | Off, name, key, size and full digest. | Review removal |
| Damaged slot | Slot name and reason from the host. Ignore the contents. | Review damaged slot removal |
| Unavailable slot or unexpected file | A warning. Say when the listing is incomplete. | None |
| Removal review | The exact copy or the damaged slot and reason. Explain what stays. | Cancel or confirm this kind of removal |

Treat the poster as someone who may have forwarded the file. Compare the
key and digest with the author separately. Show the name as one quoted
field, even if it contains a newline or a direction override. Render
buttons separately from all text.
`backend/release/src/package.rs::valid_name` limits the unquoted package
name to `[a-z][a-z0-9-]{0,31}`; the quoted field above is the poster.

Opening a new review supersedes the previous decision. Confirmation
uses the original host handle. A changed copy, another review, dismissal
or reopening the panel invalidates the old button. Test the controls
against the saved file and its post as well as the private slot.

## Disposable comparison only

Exercise the next decisions in the separate `highlight-trial` test build
with synthetic posts. Only the supplied signed example by itself gets an
install, replace, approve or start button here. Other selections can be
inspected in order. A stale decision or expired authorization for a
saved post cannot start a change. Once a change starts, it ends the
permission for that name before checking the slot, even on failure.
Other running copies continue. If a selected copy changes during startup,
the launch is cancelled and the remaining copies need a fresh Start.
The test host rechecks the original handle on every action.
Opening another panel, a change of authority or a new selection can make
an old button fail. Refresh from the host after a failure.

| Question | Show | Confirmation |
|---|---|---|
| Keep the reviewed example? | Local file with unknown sender or the checked poster and device. Show the whole copy, requested access and verification instructions. | Check and install off |
| Replace a copy? | Show both copies. For a different publisher or any other incoming file, allow inspection only. | Check and replace off; only this copy's approval ends, even on failure |
| Allow comparison? | Exact chat id, every copy in selection order with its full key and digest, new eligible text and mention/reply facts, local mark only. Otherwise silent posts in channels set to Mentions. No history. | Approve for this dialog without starting |
| Start comparison? | Repeat the chat, copies and scope. Explain that no marks are displayed and native alerts stay unchanged. | Start comparison for new arrivals only |
| Finish | Show post counts and each filter's failures and pause state in selection order. Do not show guest output or post text. | Revoke; require fresh approval to start again |

The multi-filter summary test supplies invented counts. A post can be
compared even when one filter failed. The screen starts only one filter.

Cancel by revoking the trial. Never keep a grant across dismissal, even
when the same copies and chat are selected again.
