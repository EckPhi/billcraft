# Financial integration provider contract V1

BillCraft owns original invoice PDFs, review, and effective tags. The ERP owns bank transactions, matching, reconciliations, and payment status. The adapter translates ERP facts into this contract. BillCraft never infers a bank match from invoice similarity, OCR, QR codes, or an ERP's invoice status.

## Package and connection

The [financial integration package format](../PLUGINS.md#financial-integration-packages) has three independent version fields. `schemaVersion` versions the manifest, `contractVersion` versions the financial data, and `wasmAbiVersion` versions guest execution. All three are 1 for this contract. A package version changes when its contents change.

Installing a package creates no connection. The caller opens the host with an explicitly enabled organization, installed package ID, connection ID, provider company ID, and permitted bank account IDs. A connection represents one ERP site or database. Give a new connection ID to a different ERP instance. Resolve credentials and grants for that organization and connection in the host. Store and restore them separately from the distributable package. A disabled connection never resolves credentials or calls the ERP. An installed package's version and manifest, including its Wasm digest and endpoints, pin the open connection. Open a new connection after a package update.

Use dedicated ERP credentials scoped to the company and allowed accounts. Grant read access to ERP financial records and give any write credential access only to a draft upsert endpoint. The right to change vendors is needed only while the [vendor sync](#vendor-sync) is on, and never includes their bank details. Reads and writes go through HTTPS endpoints with verified certificates. The administrator configures the ERP's origin, and the [package manifest](#endpoints) declares the paths. Endpoint grants bind each name to an operation, exact URL, method and credential. Any guest-supplied query keys must be explicitly permitted. Redirects are disabled. The host forwards no guest-supplied URL, header, or authorization value. A generic writable RPC endpoint is unsuitable as a draft grant. A deployment that cannot enforce draft-only access, idempotency, and update preconditions must leave upsert unsupported. The host exposes no payment or posting operation.

The host sends the credential only in the HTTP `Authorization` header, and guests never see it. [ERPNext](https://docs.frappe.io/framework/user/en/guides/integration/rest_api/token_based_authentication) and [Odoo since 19.0](https://www.odoo.com/documentation/19.0/developer/reference/external_api.html) accept API keys in that header. Their general APIs still do not fit this contract, because they can do more than create drafts and do not apply each key once. Each ERP therefore needs the BillCraft module, which serves every granted endpoint, including reads. In Odoo, its routes use [`auth='bearer'`](https://www.odoo.com/documentation/19.0/developer/reference/backend/http.html).

### Endpoints

The manifest's required `endpoints` array lists every request that the adapter can make, so an administrator can review it before enabling a connection:

```json
"endpoints": [
  {"name": "draft", "operation": "upsert_invoice", "method": "POST", "path": "/api/billcraft/draft"},
  {"name": "credit_note", "operation": "upsert_credit_note", "method": "POST", "path": "/api/billcraft/credit-note"},
  {"name": "original", "operation": "attach_original", "method": "POST", "path": "/api/billcraft/original", "queryFields": ["invoice", "file_name"]},
  {"name": "invoice", "operation": "read_invoice", "method": "GET", "path": "/api/billcraft/invoice", "queryFields": ["id"]}
]
```

Names are unique. A path is absolute and in its final form, without a host, query, fragment or `..` segments. `upsert_invoice`, `upsert_credit_note`, `upsert_divided_invoice` and `attach_original` use POST, and `lookup_invoice_write` uses GET. `read_changes`, `answer_requests` and `send_overview` use POST, `update_vendor` uses POST, see [Vendors](#vendors), and `read_upload` uses GET, see [Live connection](#live-connection). Other operations use either method, but a POST must be read-only at the ERP. `queryFields` lists the query keys that the adapter may set. An endpoint serves only the operation it declares, so repeat a path under another name to share it. The manifest never contains an origin, credential or company.

### Authorization

The optional `authorization` field in the manifest names the scheme in the `Authorization` header. `bearer`, the default, sends `Bearer <credential>`. `token` sends `token <credential>`, which Frappe uses for API keys in the form `key:secret`. Administrators enter the credential without the scheme.

### Connection settings

An organization can set up several ERP plugins. One of them is the main ERP, and another one can get [copies of the invoices](#copies-for-a-second-erp). Open the ERP plugin from **Settings → Plugins** and enter the ERP address, credential and company. If the adapter supports it, **Load companies** lists the companies that the account can use, and fills in the one you choose. The page lists the requests that the adapter can make. Turning the connection on approves them for this installation of the package. After an update or a new installation, the connection is unusable until someone approves it again.

- Each ERP plugin keeps its own connection. Setting up a second one changes nothing for the first. Turning one on turns the main ERP off, after a confirmation, unless you use it for copies. The one that is off keeps its credential, mappings, linked invoices, bank data and options, so you can switch back. See [Switch between ERPs](#switch-between-erps).
- Another ERP address counts as a new ERP. The connection gets a new ID, is disabled, and loses its credential and mappings. Changing only the company keeps the ID and credential, but disables the connection.
- BillCraft never returns the credential. It is stored in the instance database, which only the account running BillCraft can read, and [encrypted](setup.md#encrypt-saved-credentials) if BillCraft has a key. Browsers can only replace or remove it, and API tokens cannot use the connection.
- Before each attempt, BillCraft checks that the connection is still enabled and unchanged, and only then reads the credential. Disabling a connection therefore also stops retries.
- Uninstalling the adapter disables the connection and deletes its credential. The address, company and connection ID remain in case the adapter is installed again. Deleting the organization or the connection removes everything.
- Portable backups with invoices contain the address, adapter, company and mappings, but never the credential. See [Backups](#backups).

Some ERPs let a credential expire, such as Odoo the API keys of normal users. If the adapter reports the date in `health`, BillCraft asks for it once a day and after each connection test. The page of the ERP plugin shows the date. Three weeks before it, an open issue and the notifications about other failures ask for a new credential. The issue stays until a new one is saved or a person turns the connection off.

### Switch between ERPs

Open the page of the ERP plugin that you want to use and select **Turn on**. The confirmation names the ERP that this turns off.

- Mappings, ERP Sync, ERP Vendors, ERP Bank Data and the status in the invoice details show the ERP that was turned on last, the main ERP. Nothing is sent to an ERP that is off or read from it.
- An invoice that was sent to one ERP has no ERP record in the other one, so you can send it there, too. After you switch back, BillCraft still knows the record, and does not send the invoice again. Until you send it to the new ERP, its details show the last transfer to the previous one, with its name.
- A transfer that is not finished holds up the switch, so that BillCraft always learns its result. Wait for it, or cancel or resolve it in the invoice details.
- Invoices that wait for the unattended sync leave the queue. Those, and invoices that you accept while an ERP is off, are not sent there by themselves after you switch back. Use the [review of existing invoices](#existing-invoices).
- After you switch back, start the [vendor sync](#vendor-sync) of each vendor again, because its details can have changed meanwhile.

### Copies for a second ERP

A second ERP can get the same invoices as the main one, for example to compare both. Set up its plugin, and select **Use for copies** instead of **Turn on**.

- It gets drafts of accepted invoices and credit notes, updates of these drafts and the original PDFs. It has its own mappings, queue, linked records and its own switch for the unattended sync, which starts off.
- BillCraft reads the drafts back to notice edits, as in the main ERP. It reads no bank data or payments from the second ERP, does not sync vendors with it, and opens no live connection to it. The BillCraft page in that ERP is therefore not connected. Whether an invoice is paid comes only from the main ERP.
- **ERP Mappings**, **ERP Sync** and the ERP preview let you choose the ERP. The invoice details show the record and transfer in both.
- The two do not wait for each other. If the second one fails or rejects its credential, the main one continues, and the other way round.
- Tags that keep invoices out of the ERP apply to both.
- **Turn off** ends the copies. The second ERP keeps its settings, mappings and linked invoices, but BillCraft reports nothing about it any more. If a transfer to it is still open, the copies are only paused. Turn them on again, wait for the transfer or decide about it in the invoice details, and then turn them off. Either way, the unattended sync is off until you turn it on again. A rejected credential or an update of the plugin also pauses them: accepted invoices then wait until you turn the copies on again.
- To swap the roles, select **Switch to this ERP** on the page of the second one. The former main ERP is then off, and you can use it for copies. Its unattended sync is then off until you turn it on again.
- If you remove the main ERP, the second one becomes the main ERP and stays off until you turn it on.

### Mappings and preview

**Settings → ERP Mappings** links vendors and tags to ERP records. BillCraft saves the record ID, the company and, for a tag, the ID of its group. It asks the ERP to confirm a record before saving it. Labels are only for display.

- BillCraft never chooses a record itself. If the ERP links one record to a tag, the page suggests it. If several match, it lists them. Until someone chooses, the tag counts as not mapped.
- If a tag's group is deleted, its mapping needs a new confirmation.
- Mappings belong to one connection and company. Another company starts without mappings, and the previous ones return with the previous company. Another ERP address deletes them. Another ERP plugin has its own. Reinstalling the same adapter keeps them.
- Merging two vendors moves the mapping. If they belong to different ERP records, a person chooses one. Invoices that were already sent stay linked to their ERP invoice.
- A mapping is also the link for the [vendor sync](#vendor-sync). If the ERP renames or merges a vendor and names the new record, the mapping follows.
- **Exclude** keeps every invoice with that tag out of the ERP. It is saved with the tag, so backups contain it. A tag that excludes invoices cannot be deleted.

**ERP preview** in the invoice list shows what a sync would do with the selected invoices. It creates nothing in the ERP.

| Status | Reason |
| --- | --- |
| Excluded | The invoice has a tag that excludes it |
| Already in the ERP | An ERP invoice stores this BillCraft document ID, or the invoice is linked to an ERP record |
| Blocked | The invoice is not accepted, still waits for its PDF text, may be a credit note until a person answers that question, or lacks a number, date, total, currency or mapped vendor. It is neither an invoice nor a credit note from a supplier, an invoice has a negative total, or the adapter cannot create credit notes. Its PDF could not be read completely, and a tagging rule that depends on the text could add an excluding tag. A tag from a group that blocks export is missing or has no ERP record |
| Ready with warnings | A tag from a group that warns is missing or has no ERP record, the ERP has the same number from this vendor, duplicates could not be checked, a tagging rule could not be decided because the PDF could not be read completely, or there are several IBANs or payment references |
| Ready | Everything else. Tags without an ERP record are noted if their group is optional or they have no group |

An invoice that is excluded or blocked by its own data causes no request to the ERP. For the others, BillCraft sends only the IDs of vendors, tags, groups, mapped records and the document, and the invoice number. If the ERP fails, the preview stops instead of showing a status. It never considers whether an invoice is paid.

**Test connection** asks for `capabilities` and `health`. It uses the settings and the credential as you entered them, before you save, and until a new credential passes this test, the button in the title bar says **Save untested**. The result names a rejected credential (401), a company that the account cannot use, a missing right (403), an unreachable ERP, a timeout, rate limiting (429), ERP errors (5xx) and missing endpoints (404) separately, based on what BillCraft received rather than what the adapter reports. If no request to the ERP succeeded, the test says that the credential is not verified. Adapters should therefore make an authenticated request for `health`. Operations that the adapter does not support are listed, and do not fail the test.

Both a missing right and an unusable company give HTTP 403. The ERP tells them apart with `"code": "company"` in the JSON body of its reply to `health`. BillCraft reads only this fixed code and never shows other text from the body. Without it, the result names both as possible reasons.

`list_companies` is optional and serves only the setup page. It returns up to 500 companies as `[{"id": "3", "label": "Example Ltd"}]`, and `id` is what the connection saves. No company is known yet, so the adapter must ignore `company` in the scope. BillCraft asks only when a person selects **Load companies**, and saves nothing. The adapter must make a successful request to the ERP for it.

The ERP needs a certificate from a public certificate authority. BillCraft does not trust self-signed certificates or a private authority, even if the operating system does.

### Credit notes

An invoice or credit note that is [divided among several tags](tagging.md#dividing-an-invoice) becomes one draft with one part for each tag, such as a line for each cost center. The preview lists the parts. It is blocked if one of its tags has no ERP record, whatever the requirement of the group, or if the shares no longer add up to the total. The adapter and the BillCraft module in the ERP must support `upsert_divided_invoice`. Otherwise the invoice stays blocked, and nothing is sent.

A document with the type **Credit Note** follows the same rules as an invoice for the preview, sending, updates, changes in the ERP, the review of existing invoices and the unattended sync. It becomes a draft credit note in the ERP. The adapter and the BillCraft module in the ERP must support `upsert_credit_note`. Otherwise the credit note stays blocked, and the preview says why. The unattended sync leaves out credit notes accepted before the update that adds the support. Send them yourself or use the review of existing invoices.

- Suppliers print credit notes with positive or negative amounts. BillCraft sends both as positive amounts. A tax line that corrects the others keeps the opposite sign. If the tax is negative and neither the subtotal nor the taxable base shows whether that is a correction, the credit note stays blocked until you enter one of them.
- BillCraft sends the number of the credited invoice if the credit note names exactly one and a person reviewed it. The accountant assigns the credit note to an invoice in the ERP. BillCraft never assigns or posts it.
- After the assignment, the payment status of the credited invoice includes the credit. The credit note itself shows whether the supplier has refunded it, see [Bank data and payments](#bank-data-and-payments). It is not listed as open or overdue.
- The details of a credit note show its invoices, and the details of an invoice show its credit notes. Each link says where it comes from:
  - **Named in the document**: the credit note prints the number of the invoice. BillCraft links it only if exactly one invoice of the same vendor in the organization has this number. Otherwise it shows only the number. Ignored and deleted invoices do not count. This works without an ERP.
  - **Assigned in the ERP**: the accountant assigned the credit note there. The link shows the assigned amount, also for an invoice that only the ERP has. If the ERP invoice is not linked to BillCraft but has the number of the named invoice, both are one link. It needs an adapter that reports assignments. It disappears after the assignment is undone and BillCraft has checked the record again.
  - If the two differ, both are shown. A link never changes the payment status, amounts, tags or exports.
- If someone changes the type after the transfer, BillCraft does not turn the record into the other kind. Delete the draft in the ERP, choose **Check now** and send the document again. If it is posted, correct it in the ERP.

An invoice with a negative total stays blocked, because the type may be wrong. The [review](payment-review.md) asks for the type in this case.

### Sending and recovering a transfer

After previewing a selection in **Invoices**, choose the rows to send and select **Send drafts to ERP**. A send requires a successful duplicate search and an adapter that can create a draft, check its original key and upload an attachment. A document already linked in the ERP stays out of the selection. Review any invoice-number matches before sending. BillCraft creates drafts and uploads the original PDF in a separate step. Posting and payment happen in the ERP.

Open an invoice's **ERP transfer** section to see the current step, the last error, the scheduled retry and the ERP record. An ERP that supplies a record URL gets an **Open in ERP** link. Queued work survives a restart. BillCraft saves each request and its key before sending and checks the same key if it cannot tell whether the draft was created. It checks the recorded PDF digest or retries the attachment with its saved key when the upload result is uncertain.

If an invoice changed while the draft result was uncertain and the key lookup finds no draft, the transfer shows **Needs review**. Check in the ERP that the earlier request has settled without creating a draft, then select **Resolve draft status**. BillCraft checks the old key again. A new send requires a fresh preview. You can move an invoice to Recently Deleted while a transfer is pending. Permanent deletion and replacing its ERP destination become available after the transfer is resolved.

You can cancel a queued transfer before its first draft write, including while the connection is disabled. If the original PDF needs attention and you have confirmed the ERP record and the outcome of any pending upload, you can close the PDF step from the invoice details. The ERP record remains in the transfer history. To send an invoice again after deleting its previous record in the ERP, start from a new preview. BillCraft checks for duplicates and verifies directly that the previous record is gone.

An HTTP 401 during a transfer or check disables the connection. Open the ERP plugin from **Settings → Plugins**, repair the credential and turn the same connection on to resume. Rate limits and outages delay the connection's queue with increasing waits.

### Linked records

BillCraft remembers the ERP record of each invoice that it sent, and shows it as **ERP record** in the invoice details. It reads drafts back every hour, posted invoices daily, and cancelled or deleted ones weekly. **Check now** reads one at once. A record counts as deleted only if the ERP answers successfully that it does not exist.

These rules decide who may change what:

- **Ownership.** BillCraft owns the reviewed invoice, and the ERP owns its accounting record. Invoice data flows only from BillCraft to the ERP. BillCraft shows the ERP's values, but never copies them into the invoice.
- **Changes in BillCraft.** If the invoice, its tags or a mapping changes, the details show **Changes not sent** with each difference. **Send changes** updates the draft. This also adds a tag that had no ERP record when the draft was sent.
- **Changes in the ERP.** If somebody edits the draft in the ERP, BillCraft shows the differences and stops updating it. **Keep ERP version** accepts the edit. BillCraft then never updates the draft by itself, because an update always sends all values. **Overwrite** replaces the version on screen. If the ERP changes again in the meantime, it refuses the update and BillCraft shows the new differences. After an overwrite, updates continue.
- **Corrections.** BillCraft never changes a posted invoice. If the values differ, it shows **Correct in the ERP**. An invoice that the ERP returns to a draft counts as edited.
- **Deletion.** BillCraft never recreates a cancelled or deleted record by itself. To send an invoice again after its record was deleted, use the ERP preview. If an invoice is deleted, ignored or excluded in BillCraft, its ERP record stays unchanged and is flagged. After a permanent deletion, BillCraft keeps only the record's ID, link, state and invoice number. Later checks update the link and state, but save no invoice values.

**Settings → ERP Sync** lists every record that needs a decision. **Dismiss** hides one until something changes.

### Unattended sync

**Send accepted invoices automatically** on the setup page of the ERP plugin turns on unattended sync for an enabled connection. It needs an adapter that can create drafts, update them and read them back. It is off by default, and off again after a change of the ERP address or company.

- BillCraft sends invoices that are accepted from then on. As with automatic exports, they wait until tagging rules have read the PDF text. Older invoices need the backfill.
- It updates drafts that nobody edited in the ERP. This includes drafts that were sent before.
- Warnings about tags or payment details do not stop an invoice. A possible duplicate, or a tagging rule that could not be decided, holds it for review under **ERP Sync**. BillCraft checks this again right before each write.
- Turning it off cancels unattended transfers that have not sent anything yet. If an earlier attempt may have reached the ERP, BillCraft only looks up its result. If the ERP has none, the transfer shows **Needs review** and nothing is sent without a person.

### Existing invoices

**Settings → ERP Sync → Preview existing invoices** checks all accepted invoices that have no ERP record in BillCraft, optionally from a start date. The check runs on the server, so you can close the page. It lists exclusions, blocked invoices and possible duplicates, and sends nothing. Select the invoices to send and confirm. BillCraft checks each one again before it creates the draft, and continues after a restart. An invoice that changed since the check is checked again instead of being sent.

If the ERP already has the invoice, select **Link to** next to the record in this list or in the ERP preview. Linking writes nothing to the ERP and does not upload the PDF. The record then counts as a kept ERP version, so only **Overwrite** changes it. An ERP record can belong to only one invoice.

### Bank data and payments

**Settings → ERP Bank Data** selects the ERP bank accounts whose bookings BillCraft reads, each from a start date. The adapter must support `booked_transactions` and `confirmed_allocations`. The ERP matches payments. BillCraft only reads the result, and never writes to the bank data.

BillCraft reads each month of an account as a whole and repeats this, because old bookings can change: hourly until about six weeks after the month ends, then daily for about five months, then weekly. **Check now** reads all months at once. A month is saved only after all its pages have arrived, so an interrupted read changes nothing. If the ERP says that its bank data is older than the read, that time decides whether the data is recent.

The invoice details show the **payment according to the bank**, separately from the due date and payment details, which are only requests to pay. The invoice needs a posted ERP record.

| Status | Meaning |
| --- | --- |
| Paid, Partly paid, Overpaid | Confirmed allocations compared with the total minus credits, or with the total if the ERP does not report the open amount |
| Settled by credit | Credit notes or write-offs cover the whole total |
| Unpaid | No payment in the bank data or the ERP, and the bookings of all accounts are complete from the invoice date to the day shown |
| Unknown | Everything else, with the reason. Examples are bank data that is not recent, a missing amount in the invoice's currency, and amounts that contradict each other |

A credit note is a separate document with its own **refund according to the bank**. A refund does not change the payment status of the credited invoice. An assignment in the ERP counts for both: as a credit of the invoice, and as assigned for the credit note.

| Status | Meaning |
| --- | --- |
| Refund open | No refund in the bank data or the ERP, the bookings are complete as for **Unpaid**, and the ERP still has an open amount. A part can already be assigned to invoices |
| Partly refunded, Refunded | Confirmed incoming bookings compared with the total minus what is assigned to invoices |
| Assigned to invoices | An accountant assigned all of it to invoices in the ERP, so no money comes in |
| Unknown | Everything else, with the reason. This is also the status if the adapter does not report what is open of a credit note, because it then may not report refunds either |

If one booking pays an invoice minus a credit note, the credit note is assigned and not refunded.

- Only a confirmed allocation of a confirmed booking counts as paid. If the ERP considers more paid than the bookings confirm, the rest is shown as not confirmed. If the bank confirms nothing yet, the invoice is **Unknown** and not **Unpaid**, so that nobody pays it twice.
- If the ERP does not report a discount or write-off as credited, the invoice stays **Partly paid**, for example with 98 of 100, because the bank paid only that. BillCraft does not need to know the reason for the difference. If the ERP reports the 2 as credited, the invoice is **Paid**. If the ERP does not report the open amount, the page says so, because the rest can also still be open. Without a confirmed payment, the invoice is then **Unknown**.
- If the ERP stops reporting an allocation or booking without a reversal or retraction, it no longer counts and the invoice becomes **Unknown**.
- BillCraft shows the booking date that the ERP reports. It never derives one from another date. The value date stays empty if the ERP has none.

**Completeness.** For each month, the page shows what the ERP reports about completeness. If the ERP cannot tell, a person can use **Confirm period** with a note on how they checked it. BillCraft saves the note and time, and shows this separately from the ERP's own report. It counts only for months whose data was read after the confirmation. It can make an invoice **Unpaid**, but never paid.

**Bookings.** The page lists the bookings of a month, including incoming ones, and what the ERP matched them with. The list is only for reading and helps to explain a payment status. Match bookings in the ERP. Bookings without an invoice, such as bank fees or a missing receipt, are also handled there, so BillCraft does not ask for a decision about them.

Removing an account deletes its bookings and confirmations from BillCraft. Another ERP address deletes all of them. Another ERP plugin has its own. Another company starts without accounts, and the previous ones return with the previous company.

### Live connection

BillCraft keeps one request open to the ERP for each organization whose connection is on. The ERP answers as soon as something changed, or after about 25 seconds without a change, and BillCraft asks again. BillCraft opens this connection, so it also works where the ERP cannot reach BillCraft, for example the desktop app. It needs an adapter with `read_changes` and a current BillCraft module in the ERP, but no setup of its own.

The ERP keeps an ordered list of changes. BillCraft reads what a change names, as with [notifications](#notifications-from-the-erp), and saves the position in the list together with that work. It sends the saved position with the next request, and the ERP then deletes what came before it. If BillCraft, the ERP or the network stops in between, the same changes arrive again, which only causes another read. If the ERP does not know the position, for example after a restore or after BillCraft was off for more than a week, BillCraft reads everything again.

Scheduled reads continue at the same intervals. They are cheap, and they find what the list cannot contain, such as records that were imported directly into the ERP's database.

**Requests from the ERP.** People in the ERP can also ask BillCraft to do something, and the ERP shows them the result. An administrator allows each kind of request on the ERP plugin's page. All are off at first, and off again for another company or ERP.

| Request | What BillCraft does |
| --- | --- |
| Upload | Fetches a PDF that was uploaded in the ERP and adds it to the Inbox, like an [upload with an automation credential](automation.md). A person still reviews it |
| Link | Lists accepted invoices without an ERP record, and links one of them to an ERP record that a person chose |
| Vendors | Lists vendors that need a person, and starts their sync, decides a conflict, links or creates one. See [Vendor sync](#vendor-sync) |

BillCraft answers requests of an unknown kind as unsupported. It remembers finished requests for 90 days, so a request that arrives twice is carried out once.

**Links from the ERP.** **Let people link invoices in the ERP** does the same as **Link to** in the [review of existing invoices](#existing-invoices), but on the BillCraft page in the ERP.

- BillCraft lists the invoices with the possible ERP records and the reason for each: the same invoice number from the mapped vendor, or the BillCraft document ID on the ERP record. It never chooses one. Invoices with a tag that excludes them are left out, and so are those that could still get one because a tagging rule has not seen the whole PDF.
- The rules are those of the web interface: an ERP record belongs to one invoice, nothing is written to the ERP, and the PDF is not uploaded. BillCraft refuses the link if the invoice or the ERP record has changed since the person saw it.
- The ERP checks what a person may do. BillCraft saves the time and the name that the ERP reports, and shows both with the ERP record. The connection is the one of the link.
- A link cannot be undone, neither here nor in the web interface. If it is wrong, correct the invoice in BillCraft or its record in the ERP. If the ERP record is deleted, the invoice can be linked or sent again.

**Open work in the ERP.** The BillCraft page in the ERP can show what is open in BillCraft. An administrator turns this on with **Show open work in the ERP** on the ERP plugin's page. It is off by default, and off again for another company or ERP.

- It lists invoices waiting for review, ERP records that need a decision, and open issues. Issues that somebody acknowledged or ignored, and unpaid invoices that are not due yet, are left out.
- The ERP shows it to everybody who can read supplier invoices of this company. An entry has the vendor or name, invoice number, date, amount, due date and a link. Bank details, error messages and credentials stay in BillCraft. See [the exact fields](#open-work).
- BillCraft sends it after a change, at most every 30 seconds, and again after an interruption. It sends 50 entries of each list with the complete count.
- **Address for links** is where people open BillCraft. The links work only where that address does. People sign in to BillCraft as usual.
- Turning it off deletes the overview in the ERP. If the connection is turned off or removed first, the ERP keeps the last one until BillCraft has been away for a week.

The plugin's page shows whether the connection works and when a change or request last arrived.

- Turning the connection off, another credential or another company ends the open request at once.
- After an error BillCraft waits longer before each new attempt, up to five minutes, or one minute if the ERP cannot be reached. An upload that is waiting then stays in line for most of a day. If a proxy ends requests early, BillCraft asks the ERP to answer sooner. Allow requests of at least 40 seconds in the ERP's web server to avoid this.
- Only one BillCraft can use the live connection of a company. A second one, such as a copy of the same data, shows that it is in use and continues with scheduled reads.
- While the live connection works, the ERP does not also send notifications for the same changes.
- An open request holds up no transfers, bank reads or shutdown.

### Vendor sync

BillCraft can keep the details of linked vendors the same on both sides. An administrator turns this on with **Sync vendors with the ERP** on the ERP plugin's page. It is off by default, and off again for another company or ERP. It needs an adapter with the [vendor operations](#vendors) and a [live connection](#live-connection) that works. Without an ERP, vendors work as before.

| Details | Rule |
| --- | --- |
| Name, address, VAT ID, tax ID, contact email, website | Go both ways |
| IBAN and BIC of the main account, as one detail | Go both ways, but only after a person on the receiving side confirmed the new account |
| All other bank accounts, as one detail | Like the main account, if the ERP plugin reads them |
| Sender addresses, domains, acceptance, other names | Stay in BillCraft. The sync never changes how invoices are accepted |

**Settings → ERP Vendors** shows every linked vendor and what is different.

- Nothing changes until a person has seen the differences of a vendor and starts its sync. This also applies to vendors that are linked later, and after the sync was off.
- BillCraft remembers what each side had when they were last the same. If only one side changed a detail, the other side follows. If both changed it, a person chooses. The two sides may write the same value differently, such as an address with or without its country.
- At the first comparison there is no common value. An empty detail is filled, and two different values need a choice.
- BillCraft sends only saved vendors, not values that it read on an invoice.
- The ERP refuses a change if the vendor was edited there since the last read. BillCraft then reads it again and compares.
- BillCraft stores an address as text. It sends one only if street, postal code and town are clear. Otherwise a person enters it in the ERP.
- After a new name from the ERP, the previous one stays under **Other names**, so new invoices with it still find the vendor. If another vendor already has the new name, BillCraft does not take it. A person merges the two or renames one.
- If the ERP deletes or disables a vendor, the page shows the link as broken and BillCraft deletes nothing. If several vendors are linked to one ERP vendor, none of them is synced until they are merged or linked differently.
- **Compare with the ERP** lists vendors without a link on both sides, and suggests those with the same VAT ID or IBAN. BillCraft never links or merges vendors by itself, and never suggests by name.
- The page lists the last 100 changes with the side that changed first, the time, and the person if the ERP names one.

People who may change vendors in the ERP can do most of this on the BillCraft page there. They see all vendors of the organization with bank details, but not how invoices are accepted. An account that they enter or confirm there still waits for a person in BillCraft, and the other way round. **Open Issues** lists conflicts, broken links and changes that the ERP refused.

### Notifications from the ERP

If the ERP can reach BillCraft over HTTPS, it can also send notifications by itself. They are not necessary with a [live connection](#live-connection), which the ERP prefers while it works.

The BillCraft module in the ERP can say that something changed, so BillCraft does not have to wait for its next scheduled read. Scheduled reads continue, because a notification can get lost and the ERP cannot always reach BillCraft, for example the desktop app.

To set it up, create a [key](automation.md#keys-and-their-permissions) for the organization that allows **Notices from the ERP**, as an administrator under your name at the bottom of the sidebar, and enter it in the ERP. Add `upload` if the ERP also sends invoices to BillCraft. To replace the credential, create a new one, enter it in the ERP, and then revoke the old one. A revoked credential stops working at once. Backups do not contain API credentials, so a restored server needs a new one.

```http
POST /api/erp-changes
Authorization: Bearer <credential>
Content-Type: application/json

{
  "company": "<company ID in the ERP>",
  "bank_periods": [{"bank_account": "<account ID in the ERP>", "from": "2026-11-01", "through": "2026-11-30"}],
  "invoices": ["<invoice ID in the ERP>"]
}
```

Both lists are required, can be empty and take up to 100 entries. Dates are inclusive. The IDs are the ones that the adapter reports. Other fields are rejected, because amounts, states and matches only come from the adapter.

| Reply | Meaning |
| --- | --- |
| 202 `{"accepted": true}` | The request is valid. The reply is the same if BillCraft does not follow the company, account or invoice, or if the connection is off. With two empty lists, the request only tests the credential. |
| 400 | The request is not valid |
| 401, 403 | The credential is unknown or revoked, or lacks the scope |
| 429 | More than 60 requests in a minute. `Retry-After` says how long to wait. |

BillCraft reads only the months and records that were named. Repeated notifications share one read, at most every 30 seconds for the same month or record. A change that arrives during a read causes another one. A notification does not turn on a connection, and does not shorten its waiting time after an error.

### Backups

Backups that include invoices also include the ERP address, adapter, company, mappings, record links, unfinished transfers, selected bank accounts and confirmed periods, even without settings. Mappings and links of companies that the connection used before are included, because they apply again if it returns to that company. They never contain the credential, the bookings, which BillCraft reads again, the state and history of the [vendor sync](#vendor-sync), or the position and permissions of the [live connection](#live-connection). After a restore the connection is disabled and unattended sync is off. Enter the credential and enable the connection to continue. The vendor sync is off too, and then starts with a new comparison.

BillCraft then checks every linked record. A draft that changed after the backup counts as edited, so you decide which version to keep. Unfinished transfers first look up their original key. Unattended ones then wait for a person while unattended sync is off. Invoices that were sent after the backup have no link, but the ERP preview finds them by their document ID, and you can link them again. Do not let the original and the restored installation use the same ERP at the same time.

## ERPNext and Odoo Community

Both adapters support the same operations, so neither ERP has an operation that the other lacks. The [vendor sync](#vendor-sync) needs version 0.9.0 of both. The ERPs differ in what the ERP itself can store or prove:

| | ERPNext | Odoo Community |
| --- | --- | --- |
| Tested versions | 15.129.5 and 16.64.1, with MariaDB | 20.0 with PostgreSQL. Odoo Enterprise is not tested |
| Needed in the ERP | [BillCraft app](https://github.com/EckPhi/billcraft-plugins/tree/main/server/erpnext) | [BillCraft module](https://github.com/EckPhi/billcraft-plugins/tree/main/server/odoo-community) |
| Invoice, credit note | Draft purchase invoice, also with **Is Return** | Draft vendor bill, draft vendor credit note |
| Vendor | Supplier | Contact |
| Tag | One cost center. A draft with several is refused | Analytic accounts, at most one of each plan |
| Tax | One tax row for each tax that fits exactly one account | One purchase tax, only for an invoice with a single rate and if exactly one purchase tax fits it. That is rare with the German and Austrian charts of accounts |
| Tax does not fit | Gross total on one line, and the reviewed taxes as text for the accountant | The same |
| No posting date reviewed | The day on which someone submits the invoice | The invoice date |
| Credited invoice | Linked if ERPNext accepts the reference, without assigning it | Only the number, because Odoo would reconcile a linked bill on posting |
| One payment for several invoices, matched with several bookings | Not reported, because the ERP does not record the shares | The same |
| Booking matched directly with an invoice | Not reported. It needs a Payment Entry | Reported |
| Matching bookings | Bank Reconciliation Tool, or the BillCraft page | The BillCraft page, because Odoo Community has no screen for it |
| Value date, complete bank data | Not available. A person can [confirm a period](#bank-data-and-payments) | The same |

Any tag can be mapped, whatever its group stands for. Cost centers and analytic accounts are only the ERP's side of a mapping.

If an adapter lacks an operation, **Test connection** lists it, and the functions that need it stay off. The test does not notice an outdated module in the ERP. That shows as an error when the function is used, so update the module before the adapter. If the ERP cannot prove a payment or an amount, the adapter leaves it out, and BillCraft follows the rules under [Bank data and payments](#bank-data-and-payments) instead of guessing. The README of each module has the full list of rules.

## Guest ABI

Export a 32-bit, unshared `memory`, `alloc(len: i32) -> i32` and `invoke(ptr: i32, len: i32) -> i64`. The host copies a UTF-8 JSON request into the buffer from `alloc`. Return a packed 64-bit value with the reply pointer in the high 32 bits and the byte length in the low 32 bits. Each invocation gets a fresh bounded Wasm instance. The host checks both memory ranges. No network or filesystem access is available directly from the guest.

The only allowed import is optional:

```text
billcraft_financial_v1.call(ptr: i32, len: i32, out: i32, capacity: i32) -> i32
```

The input is UTF-8 JSON with an `endpoint` name, optional string `query` values and an optional `body` containing raw JSON text. A GET omits the body and a POST includes it. The output buffer receives `{"status":"ok","data":"<ERP response body>"}` or `{"status":"error","data":"unauthorized"}`, with the returned byte count. Treat ERP response bodies as data and omit them from errors. JSON text is transported unchanged so adapters can parse decimal tokens exactly. Constrain POST grants to dedicated read-only or draft-upsert operations at the destination.

The exchange limit is one per invocation for `upsert_invoice`, `upsert_credit_note`, `upsert_divided_invoice`, `lookup_invoice_write` and `attach_original`, and eight for other operations. Reads can retry transient transport errors, timeouts, 429 and server errors up to three attempts per exchange within the shared 30-second invocation deadline. The host applies a bounded backoff and stops if the server requests a longer wait. The host never automatically retries writes. It scopes the HTTP idempotency key to the connection, company and BillCraft document. An ambiguous write returns `uncertain_write`. A connection that fails before the request is sent returns `unavailable`.

Before the first write, save the request and its key. To recover from `uncertain_write`, call `lookup_invoice_write` with the original document ID and `idempotency_key` on the same connection. An adapter that supports `upsert_invoice` or `upsert_credit_note` must also support `lookup_invoice_write`. The host rejects a `capabilities` reply without it. The lookup covers both kinds. Grant the lookup a dedicated read-only GET endpoint. The host sends the same scoped `Idempotency-Key` as the original write. The lookup returns the original invoice ID and revision if retained, or null if no result is recorded. When it has no record of the key, the endpoint must send a successful response that says so. The host reports a 404 as `invalid_request`, because it can also mean a wrong endpoint URL. Null by itself does not prove that an outstanding request cannot still commit. Lookup validates document ownership without revalidating its current tags, hash, or acceptance status. If the document no longer exists in BillCraft, route the write for manual review.

If lookup finds no recorded result, the caller can explicitly replay the identical draft with the same key if it still passes upsert validation. If it no longer passes, route the write for manual review. Do not send a new key until the previous outcome is known. The draft endpoint must apply each key at most once. On replay it returns the original invoice ID and revision without checking `expected` again. An endpoint that cannot guarantee this must leave upsert unsupported.

### Original files

`attach_original` adds the reviewed PDF to an existing invoice. The adapter receives the invoice ID, file name and SHA-256 digest, but not the file. It makes one POST call without a `body`, and passes what the endpoint needs, such as the invoice ID, in `query`. The host then sends the PDF as the raw request body with `Content-Type: application/pdf`, a `Content-Digest: sha-256=:<base64>:` header and an `Idempotency-Key`. This key differs from the key of the draft write, even if the caller uses the same `idempotency_key` for both.

The host refuses to send a file that is missing, larger than 25 MiB or different from the reviewed document. An upload may take up to 100 seconds. The endpoint must verify the digest, store the file at most once per key and never replace another file. It replies with the file's ID and digest, and the host accepts only the digest it sent.

After `uncertain_write`, read the invoice and look for the digest in `attachments`, or repeat the request with the same key.

### Changes and requests

These three operations are optional and belong together. An adapter without them works with scheduled reads.

`read_changes` returns what changed after `position`, and may wait up to `wait_seconds` for something. `reader` is a random ID of this BillCraft process, so the ERP can tell two installations apart. `accepts` lists the kinds of requests that the administrator allowed, such as `upload`. The host allows this call 40 seconds, and does not repeat it by itself.

```json
{"position": "k3v9:118", "reset": false,
 "bank_periods": [{"account": "bank-a", "dates": {"from": "2026-11-01", "through": "2026-11-30"}}],
 "invoices": [<record ID>], "vendors": [<record ID>],
 "requests": [{"id": "8f1c", "kind": "upload", "input": {"file_name": "invoice.pdf", "sha256": "<hex digest>"}}]}
```

- The next call with the returned position confirms the batch. Until then, the ERP must return it again. Keep a request until it has a result, and send it again after a `reset`.
- Assign positions in the order in which changes become visible, not in which they were made. Otherwise a transaction that commits late can be skipped.
- `reset` means that the ERP cannot tell what happened since `position`. BillCraft then reads everything again.
- Return at most 500 periods, invoices, vendors and requests each. The rest follows with the next call.
- `vendors` is optional. Send it only if `accepts` contains `find_vendors`, because earlier BillCraft versions reject it. Name a vendor when its details, address, bank account or state change, also with its previous ID after a rename or a merge.
- The ERP refuses a second reader of the same company with HTTP 409.

`read_upload` returns the file of a request. The endpoint sends the raw PDF, up to 20 MiB. The host keeps it, and gives the adapter only `{"sha256": "<hex digest>", "size": 1234}`. The adapter returns the digest, and the host accepts only the one in the request.

`answer_requests` reports results. An outcome is `done`, `known` for a file that BillCraft already has, `refused`, `not_allowed` or `unsupported`. `document` is the BillCraft document, and `reason` is a short code. The ERP must accept the same result more than once, and ignore results of requests that it no longer has.

### Requests

New kinds of requests need no new operation. So an adapter passes `input` and each result on unchanged, including the optional `data` of a result.

| Kind | Input | Result |
| --- | --- | --- |
| `upload` | `file_name`, `sha256` | The new or known document |
| `find_unlinked` | `skip`, the number of newest invoices to leave out, and `records`, up to 500 IDs of ERP invoices without a BillCraft document | `data`, see below |
| `link_invoice` | `document` and `version` from `find_unlinked`, `record` and `revision` of the ERP invoice as the person saw it, and `person`, the name to save | `done`, or `known` if exactly this link exists |
| `find_vendors` | `skip_waiting` and `skip_billcraft`, the number of entries to leave out of each list | `data`, see [Vendors](#vendors) |
| `start_vendors` | `vendors`, each with `vendor` and `version` from `waiting` | `done` |
| `keep_erp_value` | `vendor`, `field`, and the compared values `billcraft` and `erp` | `done`. The value of the ERP then goes to BillCraft |
| `link_vendor` | `vendor` and `version` from the `billcraft` list, and `record`, the ID of the ERP vendor | `done`, or `known` if exactly this link exists |
| `create_vendor` | `record` and `version`, the ID and revision of the ERP vendor | `done`, or `known` if the ERP vendor is linked |

```json
{"version": 1, "made_at": "2026-12-31T10:00:00Z", "count": 63, "skip": 0, "linked": ["ACC-7"], "entries": [
  {"id": "<document>", "version": "<opaque>", "vendor": "Example Energy", "vendor_record": "17", "kind": "invoice",
   "invoice_number": "R-1", "invoice_date": "2026-12-01", "due_date": null,
   "total": {"amount": "120.10", "currency": "EUR", "scale": 2},
   "url": "https://billcraft.example.com/#/open/<organization>/invoices/<document>", "obstacle": null,
   "matches": [{"record": "ACC-3", "basis": "invoice_number", "linked": false}]}]}
```

- `count` is the number of all accepted invoices without an ERP record. BillCraft searches the ERP for 50 of them at a time. Those with a match come first. A part can have fewer entries if invoices changed during the search. `skip` counts in the current list, which gets shorter with each link. So subtract the invoices that were linked since the first part, or start again.
- `matches` holds IDs only, so that the ERP can check what a person may see. Cancelled records are left out. `basis` is `invoice_number` or `document`. `linked` means that another invoice has this record.
- `obstacle` explains why the search is not complete: `vendor` if the vendor has no usable ERP record, `blocked` if the invoice lacks other data or a tag from a required group, and `not_checked` if the ERP could not search.
- The top-level `linked` holds those of the requested `records` that belong to a BillCraft invoice, because a link is not visible in the ERP.
- `link_invoice` is refused with one of these reasons: `invoice_changed`, `record_changed`, `invoice_linked`, `record_linked`, `record_gone`, `cancelled`, `other_kind`, `not_accepted`, `transfer_open`, `rejected` or `unavailable`.

### Vendors

`read_vendors`, `list_vendors` and `update_vendor` are optional. The vendor sync needs all three and `read_changes`.

```json
{"version": {"record": <record ID>, "revision": "7"}, "active": true,
 "values": {"name": "Example Energy", "vat_id": "ATU12345678", "tax_id": "", "email": "office@example.com", "website": "",
  "address": {"street": "Hauptstraße 1", "street2": "", "postal_code": "4020", "city": "Linz", "region": "", "country": "AT"},
  "iban": "AT611904300234573201", "bic": "", "other_accounts": [{"iban": "DE89370400440532013000", "bic": "COBADEFF"}]},
 "changed_at": "2026-12-31T10:00:00Z", "changed_by": "Ada", "url": "https://erp.example.com/vendor/17"}
```

- `read_vendors` takes up to 50 record IDs, and returns `requested` and `vendor` for each. `vendor` is null only if the ERP says that the record does not exist. If the ERP renamed or merged the vendor, return the record that replaced it.
- `list_vendors` returns the vendors of the company in pages.
- An empty value means that the ERP has none. Leave a detail out if the ERP has no place for it. Return the primary address and the primary bank account.
- `other_accounts` holds up to 40 other bank accounts with an IBAN. Leave it out if the adapter only knows the primary one, because an empty list means that the ERP has no others.
- `revision` must change with every value, so it also covers an address or a bank account that is a separate record.
- `active` is false if the ERP keeps the vendor, but nobody should use it any more.
- `update_vendor` gets `expected` and the `values` to change, and returns the vendor as it is afterwards. The other details stay. It never contains `iban`, `bic` or `other_accounts`, and the ERP should refuse them. An empty country or region means that the ERP keeps its own.
- The ERP refuses an update with HTTP 409 if `expected` is not the current revision, 403 if the account may not change vendors, and 417 or 422 if a value is not valid. After 403, 417, 422 or a second 409 for the same revision, BillCraft tries the same values again an hour later, or sooner if the ERP changed them. It does the same if the answer still has the old value. The host does not repeat an update by itself. BillCraft reads the vendor again if the answer is lost.

The `data` of `find_vendors`:

```json
{"version": 1, "made_at": "2026-12-31T10:00:00Z", "url": "https://billcraft.example.com/#/open/<organization>/vendors",
 "waiting_count": 1, "waiting": [{"vendor": "<vendor>", "name": "Example Energy", "record": "17", "label": "Example Energy",
   "condition": "decide", "problem": null, "version": "<opaque>", "url": null, "changed_at": 1798711200, "changed_by": "Ada", "read_at": 1798711260,
   "details": [{"field": "vat_id", "step": "conflict", "billcraft": "ATU12345678", "erp": "ATU87654321", "by_hand": false, "name_taken": false}]}],
 "billcraft_count": 1, "billcraft": [{"id": "<vendor>", "name": "Example Water", "version": "<opaque>", "url": null,
   "details": [["name", "Example Water"], ["bank", "AT611904300234573201"]],
   "matches": [{"id": "18", "name": "Example Water Ltd", "reason": "iban"}]}],
 "suggested": [{"id": "18", "matches": [{"id": "<vendor>", "name": "Example Water", "reason": "iban"}]}], "linked": ["17"]}
```

- `waiting` holds linked vendors that are not the same yet. `condition` is `shared`, `missing`, `inactive`, `start`, `decide` or `waiting`.
- `field` is `name`, `postal_address`, `vat_id`, `tax_id`, `contact_email`, `website`, `bank`, which is the IBAN, a space and the BIC, or `other_banks`, which has each other account like that, sorted and with `, ` between them. Two values of `other_banks` are the same if they have the same IBANs. This detail is left out while `bank` differs, because it depends on which account is the main one. `step` is `to_erp`, `from_erp` or `conflict`. `name_taken` means that another BillCraft vendor already has the name from the ERP, so people merge or rename one of them in BillCraft first. `by_hand` means that a person in the ERP has to enter the value there. The ERP then saves it itself, and BillCraft sees that both sides are the same. To take BillCraft's value in a conflict, do the same.
- `address` has the parts of BillCraft's address, as in `values`. A detail or a vendor of the `billcraft` list has it only if the parts are certain.
- `problem` is null, `missing`, `not_allowed`, `refused` or `failed`.
- `billcraft` holds BillCraft vendors without a link, and `suggested` the ERP vendors that match one of them. `reason` is `vat_id` or `iban`. `linked` holds the IDs of up to 5,000 linked ERP vendors.
- The lists hold 50 entries at a time. They show bank details, so the ERP must show them only to people who may change vendors.
- A request is refused with one of these reasons: `changed`, `missing`, `vendor_linked`, `record_linked`, `same_name` or `rejected`.
- `create_vendor` leaves out the bank details, which then wait for a confirmation in BillCraft.

### Open work

`send_overview` tells the ERP what is open in BillCraft. It is optional and needs the three operations above. `reader` is the one of `read_changes`. `overview` replaces the previous one, and is null while an administrator has not turned it on. The ERP then deletes what it has.

```json
{"reader": "1f0c", "overview": {"version": 1, "made_at": "2026-12-31T10:00:00Z", "sections": [
  {"id": "inbox", "count": 63, "url": "https://billcraft.example.com/#/open/<organization>/inbox", "entries": [
    {"id": "<document>", "kind": "review", "title": "Example Energy", "invoice_number": "R-1", "invoice_date": "2026-12-01",
     "month": null, "amount": {"amount": "120.10", "currency": "EUR", "scale": 2}, "due": null,
     "url": "https://billcraft.example.com/#/open/<organization>/inbox/<document>"}]},
  {"id": "erp_records", "count": 0, "url": "…", "entries": []},
  {"id": "issues", "count": 0, "url": "…", "entries": []}]}}
```

- `version` rises only with a change that an ERP module could misunderstand. The ERP must ignore sections and fields that it does not know, and show an unknown `kind` in a general way.
- `count` is complete. `entries` holds the first 50.
- `id` stays the same while the entry is open, and is unique in its section.
- `kind` is `review` in the Inbox, `erp_sync` for ERP records, and one of these for issues: `vendor_sync`, `overdue`, `partly_paid`, `no_due_date`, `overpaid`, `payment_reminder`, `payment_unknown`, `type_question`, `same_invoice`, `higher_price`, `missing_tag`, `missing_pdf`, `missing_total`, `missing_invoice`, `export_failed`, `monthly_export`, `bank_data`, `collection` or `plugin_missing`.
- `title` is the vendor, or else the name of the export destination, integration or plugin. `invoice_number` is the file name if there is no number yet. `month` belongs to a monthly export. `amount` is the total in the Inbox, and the open or overpaid amount of an issue. Everything except `id`, `kind`, `count` and `entries` can be null.
- `url` starts with http or https and contains no credential. It is null without an address. For `bank_data` it opens the list.

### Reading invoices back

BillCraft owns the reviewed values and the ERP owns the accounting record. `read_invoice` reports what the ERP holds so that BillCraft can show the record's state and notice edits. It never changes the invoice in BillCraft.

- `state` is `draft`, `posted` or `cancelled`. A deleted invoice is null. Report a failed or forbidden read as an error, never as null.
- `version.revision` must change whenever a value in `content` or the state changes. It must not change for anything else, such as a comment or an attached file. Otherwise BillCraft would mistake its own upload for an edit.
- The draft endpoint must compare `expected` with the current revision in the same transaction as the update, and refuse to update an invoice that is no longer a draft. Report both as `conflict`.
- `content` holds the ERP's current values. Its `kind` is `credit_note` for a credit note and can be left out for an invoice. `credited_invoice` is the number of the invoice that the ERP record names. If the accountant has linked an invoice, report the number of that one. Leave out what the ERP does not store. To find edits, compare two reads, not a read with the sent draft, because an ERP can normalize or drop values.
- `settlement` holds the `open` amount of a posted invoice and the amount `credited` by credit notes, both in the currency of the total. For a posted credit note, `open` is what the supplier still owes, and `credited` is what is assigned to invoices. Both are positive, like the total. Report it for credit notes only together with their refunds in `confirmed_allocations`, because BillCraft then considers a credit note without a refund open. A discount or write-off can also be reported as `credited`, but does not have to be. A payment changes it without a new `revision`. An adapter that supports `confirmed_allocations` should report it. Leave it out if the ERP cannot explain what reduced the open amount. BillCraft then compares the confirmed payments with the total, and the payment status stays unknown if there are none. It never counts as a bank payment.
- `assignments` lists what the ERP has recorded between a posted credit note and posted invoices: `record`, `number` and `url` of the other side, and the positive `amount` in the currency of the total. A credit note lists its invoices, an invoice its credit notes, each record once. Report an empty list if there are none, and leave the field out if the ERP cannot tell. A mere reference, such as the number the credit note names or an ERPNext **Return Against**, is no assignment. Leave out an assignment whose amount is not certain. Announce both records if one changes or is undone.
- `url` opens the record. The host accepts only HTTPS links on the connection's own origin.

`find_invoices` looks for invoices that may already represent a document. The basis `document` means that the ERP record stores the BillCraft document ID. BillCraft searches without a vendor if the vendor has no confirmed record, and then uses only `document` matches. `invoice_number` means the same number, from the requested vendor if one was given, and is only a hint for a person to review. The returned `content` must show that number, and the vendor if requested. The host ignores only case and surrounding spaces, and rejects the whole reply if a match lacks this evidence. Search invoices and credit notes, whatever the kind of the document is, and report the `kind` of each match. Return at most 50 matches, each invoice once. An empty list means that the ERP was searched and has none.

`search_records` returns vendors, tag targets or bank accounts (`bank_account`) that a person can choose, with a label and an optional detail to tell similar records apart. Empty text lists all of them. Labels are for display only, and mappings store the record ID. BillCraft reads up to four pages of a search, so return the best matches first.

## Financial data

The wire structs are in [contract.rs](../src/financial/contract.rs). An example status probe request is:

```json
{
  "contract_version": 1,
  "scope": {
    "organization": "billcraft-org",
    "connection": "connection-a",
    "company": "erp-company"
  },
  "request": {"operation": "capabilities"},
  "cursor": null
}
```

- `capabilities` returns the supported operations. `health` returns provider version, observation time, and ready, degraded or unavailable state. An ERP whose credentials expire adds `credential_expires_at`, the UTC time when the one in the request does. It is missing or null if the credential never expires. Errors carry a stable code and no provider message.
- `upsert_invoice` takes the accepted BillCraft document ID and original PDF hash, reviewed invoice number and amounts, external vendor, effective tag mappings, invoice date, optional ERP posting and due dates, optional service period, and optional subtotal, tax summary and payment details. Amounts in a draft share the currency and scale of the total. Payment details are the reviewed payee, IBAN, BIC and references as evidence, and never instruct the ERP to pay. For updates it accepts the expected record ID and provider revision. Its result gives the provider invoice ID and revision. The original file follows in a separate [`attach_original`](#original-files) request. Durable transfer state belongs to the invoice transfer workflow.
- `upsert_credit_note` takes the same draft with `"kind": "credit_note"` and, if the document names it, the number of the `credited_invoice`. The amounts are what the supplier credits, so the total is never negative. Create a draft credit note, such as a return or a refund, and convert the signs if the ERP stores them differently. Never post it or reconcile it with an invoice, and do not let the ERP do so when a person posts it, unless that person assigned it. Set a reference to the credited invoice only if exactly one posted invoice from this vendor has that number. Use a separate endpoint in the ERP module, so that an older module refuses the request instead of creating an invoice. For an update, refuse a record of the other kind as `conflict`. The host sends `upsert_invoice` without `kind` and `credited_invoice`.
- `upsert_divided_invoice` takes the draft of an invoice or a credit note (`kind`) that is divided among tags of one group. `shares` has an entry for each tag with `tag` (a mapping like those in `tags`), `percent` with at most two decimal places, `total`, and `taxes` with one amount, or null, for each line of `taxes` of the draft. The percentages add up to 100, and the amounts exactly to those of the draft. An amount of a share can have a larger `scale` than those of the draft, such as `60.00` of `100`. If the draft has a `subtotal` but no `taxes`, the shares do not say how much of them is tax. `tags` only has the tags of other groups. Two tags can have the same record. Write the amounts to the record as they are instead of calculating them from the percentages again. Use a separate endpoint in the ERP module, so that an older module refuses the request. `read_invoice` returns `shares` in `content`, with the `target` and the current `total` of each part, for a record that was created in this way, and all their records in `tags`. Leave `shares` out for all others.
- `read_invoice`, `find_invoices` and `search_records` are described in [Reading invoices back](#reading-invoices-back).
- `resolve_vendor` and `resolve_tags` resolve explicit local IDs and can verify candidate ERP mappings supplied by the caller. A configured candidate must match a returned mapping. Both return the record with its current label, like `search_records`. Tags may map to ERP dimensions without giving a local tag group special meaning. A successful vendor lookup may return null. A tag lookup returns exactly one result per requested tag, described in [Tag mapping](#tag-mapping).
- `booked_transactions` returns scoped transactions with a substantiated bank booking date, optional bank value date, exact amount, and source status provenance. The optional counterparty, its IBAN, a description and a link are only shown to people. Text must not contain line breaks or other control characters. A booking window uses inclusive dates. ERP posting date and bank value date cannot substitute for bank booking date.
- `confirmed_allocations` returns one independently identified link for each invoice/transaction allocation, with the bank amount and the invoice-side amount when known. A bank refund of a credit note is an allocation with `"kind": "credit_note"`, the credit note as `invoice` and positive amounts. The `kind` can be left out for an invoice. It must be the kind that `read_invoice` reports, or the allocation proves nothing. The bank amount and the invoice-side amount have the same sign, which must be that of the transaction. If a credit note reduced a payment, report only what the bank moved for the invoice, and the rest as `credited` in its `settlement`. The booking date must be that of the transaction. Report the invoice-side amount if the currencies differ. Multiple rows can link one invoice to several transactions or one transaction to several invoices. Emit only sourced confirmed, reversed, or retracted facts. Carry reversal links when known, and never infer retraction from an omitted record. ERPNext and Odoo delete a match when a person undoes it, so the ERP module must log this for the adapter to report it as `retracted`. Otherwise the invoice's payment status stays unknown.
- `coverage` reports bank account coverage for a window, using complete, partial or unknown. Complete coverage supplies the queried interval, a source and the last successful observation. `last_successful_at` is when the source last confirmed the data in this reply, including matches. It is not when a statement was imported. An ERP that answers from its own current records gives the time of the request, and one that answers from a cache gives the time of the cached data. BillCraft treats a payment status as unknown once this time is too old. Partial coverage reports known intervals within the query. A successful empty page cannot establish coverage.

All records carry provider IDs scoped to the organization, connection, company and record kind. Transactions and allocations also carry the bank account. IDs persist across retrievals, while revisions are opaque and may change. Bank and search pages supply an optional opaque continuation cursor. The host binds it to the originating scope, adapter package release and request, including the account and window. After an adapter upgrade, restart the window from a safe checkpoint. Each page contains at most one row per provider ID. Reuse an ID with a new revision for an updated fact.

Money is an exact signed decimal string with an uppercase three-letter currency and a scale such as 2 for EUR or 3 for KWD. The net sign must preserve direction from the source, with positive bank inflows and negative outflows. The contract stores up to 38 digits and scale 18, and prohibits exponents and floating-point conversion. Allocation amounts carry their own currencies so amounts in different currencies are never silently combined.

### Tag mapping

A mapping links a BillCraft tag ID, and the ID of its group if it has one, to a provider record ID. The host sends no tag or group names to the adapter, so renaming a tag or group in BillCraft does not affect a mapping. Adapters must look up records by ID and never by name or label. The provider ID must also survive a rename. If a provider's own record key changes on rename, the adapter must use another stable identifier or report the tag as `unknown`.

`resolve_tags` returns one of these results for each requested tag:

```json
[
  {"status":"mapped","data":{"tag":"tag-a","target":{"record":{"scope":{"organization":"billcraft-org","connection":"connection-a","company":"erp-company"},"account":null,"kind":"tag_target","id":"erp-target"},"label":"House A","detail":null,"url":null}}},
  {"status":"unknown","data":{"tag":"tag-b"}},
  {"status":"ambiguous","data":{"tag":"tag-c","targets":[
    {"record":{"scope":{"organization":"billcraft-org","connection":"connection-a","company":"erp-company"},"account":null,"kind":"tag_target","id":"erp-target-a"},"label":"House A","detail":"100","url":null},
    {"record":{"scope":{"organization":"billcraft-org","connection":"connection-a","company":"erp-company"},"account":null,"kind":"tag_target","id":"erp-target-b"},"label":"House A","detail":"200","url":null}
  ]}}
]
```

- If the request has a candidate for a tag, only confirm that the record exists. Return `mapped` with it even if other records match.
- Without a candidate, `mapped` is a suggestion that a person must confirm. The reply contains no group, because BillCraft adds the tag's current one when it saves the mapping.
- `unknown` means that no provider record matches, including when a configured candidate no longer exists.
- `ambiguous` lists at least two different records. The adapter must not choose between them.
- An empty list is valid only when no tags were requested. The host rejects a reply that omits a requested tag.
- `{"status":"unsupported"}` for the whole operation means that the adapter cannot map tags at all.

`upsert_invoice` accepts only resolved mappings. The host does not require one for every effective tag, so the caller decides whether an invoice with an unknown or ambiguous tag may be sent.

Adapter transcripts should cover a renamed provider record, an unknown tag and an ambiguous tag.

### Empty and unsupported results

A successful empty page and unsupported operations are distinct:

```json
{"status":"ok","data":{"operation":"booked_transactions","data":{"items":[],"next_cursor":null}}}
```

```json
{"status":"unsupported"}
```

### Compatibility

The bank details of a transaction, `settlement` and the record kind `bank_account` were added to contract version 1 after BillCraft 2.10.0. They are optional, so earlier adapters still work. Earlier BillCraft versions reject replies that contain them, so an adapter that sends them must set `minBillCraftVersion` to the first release that supports them. The same applies to `read_changes`, `read_upload`, `answer_requests` and `send_overview`, to `upsert_credit_note`, to the fields `kind` and `credited_invoice`, and to the `kind` of an allocation. An adapter that reports the last one, a `settlement` for a credit note, or `assignments`, needs BillCraft 2.14.0. One that declares `list_companies` needs 2.15.0. One that declares `upsert_divided_invoice` or returns `shares` needs 2.18.0. An adapter without them receives no credit notes and only sees requests that it already knows.

## Adapter conformance

The BillCraft suite runs the installed-package host against a synthetic Wasm module. Adapter repositories can exercise the same host and validators with synthetic transport transcripts:

```sh
BILLCRAFT_FINANCIAL_TEST_PACKAGE=/path/to/adapter.zip \
BILLCRAFT_FINANCIAL_TEST_TRANSCRIPT=/path/to/transcript.json \
cargo test --no-default-features --bin billcraft financial::tests::external_adapter_conformance -- --ignored
```

A transcript is an array of cases. Each case contains a typed `request`, a list of expected `exchange` calls, and the expected typed reply. A scripted exchange supplies the expected `operation`, `endpoint`, optional `query`, nullable `body`, and `response` such as `{"Ok":"<synthetic ERP response>"}` or `{"Err":"rate_limited"}`. Every scripted call must be used. To test later pages of a search or bank query, add `next_pages`, a list of objects with their own `exchange` and `expected`. The harness repeats the request for each one with the cursor of the page before it. The harness sends each request exactly as written, and a call that differs from the script fails the case. The fixture scope is `billcraft-org`, `connection-a`, `erp-company` and `bank-a`. It contains the vendor `billcraft-vendor` and the tag `building-a` in the group `cost-centre`. For an `upsert_invoice`, `upsert_credit_note` or `upsert_divided_invoice` case the harness creates the accepted document from the request's `document`, `document_sha256`, tags and shares. For `lookup_invoice_write`, `attach_original` and `find_invoices` cases it creates a document with the requested ID in the fixture organization. An `attach_original` case must use the digest of the fixture PDF, `56ecc4ac884730e4db9fdc6231a136e85d22909e2302c3a1f39e21941239b625`. The harness applies the same rules to each call as the HTTPS connection: a declared endpoint and query keys, no `body` for GET or `attach_original`, and a JSON `body` for any other POST. Supply only synthetic data. This harness never makes HTTP requests.

The tested versions and the differences between the two ERPs are under [ERPNext and Odoo Community](#erpnext-and-odoo-community). Details belong to the adapter packages. Document which deployments expose statement-origin booking and value dates, explicit allocation and reversal links, and bank-feed coverage. An adapter reports unsupported or incomplete evidence where its provider cannot substantiate a capability.
