# Monthly closing

This guide covers the whole month: collect invoices, send them to the ERP, let the ERP match the
payments, and give the tax adviser a complete package. BillCraft never matches payments itself.

- [Set it up once](#set-it-up-once)
- [Test it with a past month](#test-it-with-a-past-month)
- [Every month](#every-month)
- [Corrections](#corrections)
- [Monitoring](#monitoring)
- [When something fails](#when-something-fails)
- [Credentials](#credentials)
- [Go back](#go-back)

## Set it up once

1. **Sources.** Choose one path for each supplier: a website plugin, email, or the
   [upload of scans](automation.md#upload-scanned-invoices). One path avoids duplicates.
2. **Tags.** Create one tag group for the folders of the package, such as a cost center, and block
   exports without a tag of this group. Add [tagging rules](tagging.md#tagging-rules) for suppliers
   that always belong to the same tag. Create a tag for private invoices.
3. **ERP.** Install the ERP plugin, enter the connection and test it. Map vendors and tags under
   **Settings → ERP Mappings**, and **exclude** the private tag. Check the mappings with **ERP preview**
   before you send anything. See [Connection settings](financial-integrations.md#connection-settings).
4. **Bank data.** Select every bank account that pays invoices under **Settings → ERP Bank Data**, with
   a start date before the first month that you need. A missing account makes payments look open.
5. **Destination.** Create a folder destination with **Organize by: Bank booking month** and the group
   from step 2. Check that the private tag is under **Leave out invoices tagged**. Leave the automatic
   export off for now.
6. **Time zone.** Set it for the organization under **Settings → General**. It decides when a day and a
   month end.

## Test it with a past month

Do not replace your current process before one past month gives the same result. Keep the numbers of this
test out of public issues.

1. Choose a month that is closed and that you delivered by hand. Use a separate destination with an empty
   folder.
2. Load its invoices, and send them to the ERP with **Preview existing invoices**. Skip the ones that
   the ERP already has, and link them instead.
3. Export the month and compare it with the package that you delivered:

   | Compare | Expected |
   | --- | --- |
   | Invoices in both packages | All of them, with the same tag |
   | Invoices only in one package | Each one has a known reason |
   | Sum of `allocated_amount` for each tag and currency | The same as before |
   | Outgoing bookings under **ERP Bank Data** | Each one is matched, or has a known reason such as a bank fee |
   | Refunds from suppliers under **ERP Bank Data** | Each one is matched with its credit note |
   | Invoices with an unknown payment | None |
   | Private invoices | Not in the package, the manifest or the report |

4. Write down missing and extra invoices, wrong tags, corrections and the time it took. Solve every
   difference or explain it. A difference without an explanation means that the test failed.
5. Repeat the test with a second month if you changed settings because of the first one.

Turn on **Send accepted invoices automatically** and **Export every month automatically** only after
that. Keep your previous process for one more month and compare again.

## Every month

1. **Collect.** Check **Open Issues** for integrations that failed or need a new sign-in, and for
   [regular invoices that did not arrive](tagging.md#missing-invoices). Get those before you continue. This only finds
   vendors with regular invoices, so step 4 is still needed.
2. **Review.** Empty the Inbox. Also look at **Probably not an invoice** there, which holds PDFs from emails
   such as terms and conditions. Give every invoice its tag.
3. **ERP.** Resolve possible duplicates and changed records under **Settings → ERP Sync**. Post the drafts
   in the ERP.
4. **Match.** Import the bank statement in the ERP and match every payment there. Handle payments without
   an invoice there as well, and get the missing invoices. Match a refund from a supplier with its credit
   note. Under **ERP Bank Data**, every outgoing booking of the month is matched or has a known reason.
5. **Check.** Open **Export month**. The package is complete if nothing is listed as incomplete. The
   manifest and the report name every payment in it. A credit note that the supplier refunded is in the
   month of the refund with its own PDF and a negative amount, and is marked as a credit note. One that is
   assigned to an invoice is not in the package, because no money came in for it. This is about invoices
   and credit notes only. BillCraft does not check other bookings, so a complete package does not mean
   that step 4 is done.
6. **Deliver.** The automatic export writes a complete package on the day that you chose, whether step 4
   is done or not. Finish step 4 before that day, or before you pass the package on. If the package is
   not complete, it waits and then shows **Needs your review**. You can export it as it is. The manifest
   then says what is missing.

## Corrections

A package that was delivered never changes. If a payment, tag or invoice of the month changes later,
the history shows **Changed since the export**, and **Open Issues** lists the month. This also happens once
after an update of the ERP plugin that adds refunds, for each delivered month with a refunded credit note.

1. Open **Export month** and check the preview of the correction.
2. Export it. It adds new files with `_r2` in the names of the manifest and the report. Earlier files stay.
3. Tell the recipient that the newest manifest counts. Its `replaced` and `withdrawn` lines name the files
   that no longer count.
4. If you made an invoice private, its `withdrawn` line has no name, number or path. The preview of the
   correction shows which file it is. Tell the recipient privately which file to delete.

Never edit or delete files in the package folder by hand.

## Monitoring

- **Open Issues** shows what needs a person in BillCraft. An empty page is not enough to close a month.
  Payments that nobody matched are only visible in the ERP and under **ERP Bank Data**, so check the
  outgoing bookings there, and the preview under **Export month**.
- **Settings → Notifications** sends new issues by email, to a service such as ntfy or Slack, or to a webhook, once a day at most. A quiet day
  sends nothing, so also check that BillCraft runs, for example with a monitor that opens its address.
- **Settings → ERP Bank Data** shows when each account was read last. If the data is old, BillCraft does
  not call an invoice unpaid and holds payment reminders.

## When something fails

| Problem | What BillCraft does | What you do |
| --- | --- | --- |
| A sign-in expired | Keeps the earlier invoices and lists the integration | Sign in again and collect |
| An invoice from an email is missing | Names every skipped PDF in the run log of the email integration. After a long run, the first lines are only in the server log | Open the integration and choose **Advanced → Read emails again**, then start it |
| The ERP cannot be reached | Tries again. Known payments stay, and payments become *unknown* when the data is old | Check the ERP, then use **Test connection** |
| The answer of the ERP was lost during a transfer | Looks up the result before it sends again, so there is no second draft | Decide only if it says **Needs review** |
| The folder is not available | Tries again with the same revision | Make the folder available |
| BillCraft stopped during an export | Continues with the same revision. A month folder without a manifest is not finished | Nothing, or export the month again |
| BillCraft was off for some weeks | Catches up on every missed month | Check **Open Issues** |
| The server is lost | – | Restore a backup, see below |

To restore, follow [Local storage, backup and restore](setup.md#local-storage-backup-and-restore) and stop
the old installation first. Then enter the ERP credential, enable the connection, check the bank data, and
turn on the automatic export and the notifications again. They stay off after a restore, so that two
installations never work at the same time.

The history of the packages is in the backup, but the automatic export starts again with the current
month. Compare the history with what you delivered, and export missing earlier months yourself.

## Credentials

- Create a separate user in the ERP for BillCraft. It needs to read invoices, payments and the chosen
  accounts, and to create drafts. It must not post invoices or create payments.
- Enter the credential on the setup page of the ERP plugin. BillCraft never shows it again. To replace
  it, create a new one, enter it, test the connection, and then delete the old one in the ERP.
- [Encrypt saved credentials](setup.md#encrypt-saved-credentials), and protect the server and its
  backups. A normal backup contains none.
- Never put credentials, bank data or invoices into a GitHub issue.

## Go back

You can return to your previous process at any time, because the ERP and the delivered packages do not
depend on BillCraft.

1. Turn off **Export every month automatically** and **Send accepted invoices automatically**.
2. Disable the ERP connection. This also stops transfers that wait.
3. Go on in the ERP. Drafts, posted invoices and matched payments stay there.
4. Keep the package folder and a backup of BillCraft.

If only a new version of BillCraft causes problems, restore the backup that you made before the update with
the earlier version. An earlier version may not open a newer database.
