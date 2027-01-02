# Review payment details

Open a document in the Inbox, or an accepted invoice with **Edit**, and look at **Payment**. If recognition
is enabled for your organization, new PDFs are analyzed automatically. Use **Analyze payment
details** under **How this was read** for an existing document, then **Refresh evidence** to see queued or running results.
Use **Upload scan** in the Inbox to add a PDF, PNG or JPEG for review. Image uploads are
stored as a one-page PDF preview with the original orientation applied.

A file from an email or an upload starts without an invoice ID. BillCraft shows the file name instead, but
never sends it to the ERP as the invoice number. The Inbox fills in the number and the date that it reads in the PDF.
Until you accept or save them, the document has the day it arrived as its date. Versions before 2.11 saved the file
name as the invoice ID. BillCraft corrects that for files that still wait in the Inbox, if the printed number is a part
of that name and nobody filled in other values.

## PDFs from emails that are not invoices

An email can also bring terms and conditions, an order confirmation, a quote, a delivery note, a payment
reminder, an account statement, or payslips and reports from your accountant. BillCraft reads the text of every PDF from an email and looks for a heading, an
invoice number, a total, a VAT number and an IBAN, in German and English. The file name and the subject only add to
that. Nothing leaves your computer for this check. Each PDF gets one of three results, with the reason:

- **Invoice.** It waits under **To review** in the Inbox. If its vendor has [Auto Accept](#auto-accept), BillCraft
  accepts it, unless something about it is unusual.
- **Probably not an invoice.** It has its own view in the Inbox. Choose **It is an invoice** to move it back.
- **Not sure.** It waits under **To review**, also for a vendor with Auto Accept. A PDF without readable text, such
  as a scan without text recognition, always ends up here.

BillCraft remembers **It is an invoice** for the vendor of the document. The button is also next to the note on a PDF that
BillCraft is **not sure** about. The next PDF of that vendor with the same heading, or the same file name without its
numbers, is treated like this:

- **Probably not an invoice** becomes **Not sure**, so it waits under **To review**. Auto Accept still leaves it to you.
- **Not sure** becomes **Invoice**, also for Auto Accept, if the heading, the reason for the doubt and everything else
  that BillCraft found are the same. The file name alone is not enough. A PDF without a heading, an invoice number or a
  total stays **Not sure**. So does one with pages that can't be read, and one that can be a reminder, a statement or
  another notice about a payment.

The Inbox shows which decision was used. To see or remove the decisions, open the vendor under **Vendors**. They count
only for this vendor and stay on your computer.

### Payment reminders

A payment reminder is no invoice, but you should know about it. BillCraft recognizes one in German and English, as a PDF
or as the text of an email, and lists it under **Open Issues**. It is never accepted, exported or sent to the ERP.

- **Its invoice.** BillCraft links it to the invoice of the same vendor with the number that the reminder names. Several
  invoices are possible. If the invoice is not in BillCraft, the issue says so, because then the invoice itself is missing.
  If no link is clear, choose **Choose invoice…**.
- **Level, fee and new deadline** appear if the reminder prints them clearly. Otherwise they stay empty. A period such as
  “within 7 days” gives no date. A fee does not change the amount of the invoice.
- **Already paid?** If the ERP reports the invoice as paid, the issue says so with the booking date.
- **Not clear?** Then the issue asks you. Answer **It is a payment reminder** or **Not a payment reminder**. For a PDF, you
  can also choose **It is an invoice** in the Inbox. If you say that an email without a PDF is no reminder, BillCraft no longer asks about
  later emails of this sender with the same subject, apart from the numbers.
- **Auto Accept** leaves an invoice in the Inbox if the subject of its email speaks of a reminder or an open invoice.

The invoice shows its reminders too. To hear about them, turn on **Payment reminders** under **Settings →
Notifications**. An answer to a reminder is not one, so BillCraft leaves out emails whose subject starts with “Re:” or “AW:”.
PDFs that you upload are not checked for reminders. Emails from before this version are only read after **Read emails
again**, but PDFs in the Inbox that BillCraft already took for a reminder are listed right away.

### When this happens

Auto Accept therefore starts a moment after an email arrives, once the text is read. Nothing is deleted. A credit
note counts as an invoice here, unless its e-invoice data says that it is a credit note.

## Auto Accept

With Auto Accept, BillCraft accepts the invoices that a vendor sends by email. It saves the number, the date, the total and
the other values that the review would fill in, with their source. Then the invoice goes to your export destinations and, if
you turned that on, as a draft to the ERP. Nothing is paid by it. Uploads and scans always
wait for you.

**The offer.** After you accepted three invoices of a vendor in a row without correcting a value, the Inbox offers to accept
the next ones automatically. You see the three invoices, where new ones go, and IBANs to save. How the vendor is paid may
have been your choice each time: the offer remembers it. A corrected value, or a vendor that you had to choose yourself,
starts the count again. Tags and notes are no correction. Invoices that a program or Auto Accept itself took do not count.
**Not now** hides the offer for this vendor for good. You can always turn Auto Accept on or off under **Vendors**.

**What still waits for you.** The invoice stays under **To review**, with the reason, if

- the number, date, total, currency or the way it is paid is missing or not clear, or a page could not be read
- it shows an IBAN that is not saved for the vendor, also next to a known one, in e-invoice data, or in a QR
  code if text recognition is on. If the QR codes could not be read, the invoice waits too. This includes vendors without a saved IBAN. It does not matter for a direct debit or an invoice that is already paid
- it is [much higher than usual](#invoices-that-are-much-higher-than-usual). If that can't be told,
  because there are too few earlier invoices or their totals vary a lot, it is higher than every invoice that a person
  accepted, or than every accepted one if a person accepted none
- its currency is another one than before, or its VAT ID is not the one saved for the vendor
- its date is more than a week after the email or more than a year before it
- a value in the [place from earlier invoices](#places-that-billcraft-remembers) is not the one that the page clearly names
- a value comes from such a place, and a person has not accepted it unchanged on two more invoices yet
- it can be a credit note, a payment reminder or the same invoice as another document
- its vendor was recognized only by the domain of the email, and no invoice from this sender address was accepted before
- a mail server reported in the email that the sender address may be forged. That is a failed DMARC check, or failed DKIM
  and SPF checks. Without such a report, BillCraft can't tell

Until the text recognition is done, BillCraft waits with its decision. Once you change such an invoice, it waits for you to
accept it. Once you change the vendor, for example to save an IBAN, BillCraft checks its waiting invoices again.

**Afterwards.** All Invoices can show only invoices that were accepted automatically. If you correct one of them, BillCraft
asks whether to turn Auto Accept off for the vendor. Versions before 2.18.0 saved no values with Auto Accept. To add
them, use [Fill in totals](#accepted-invoices-without-a-total), which then also shows the number and the date.

## Emails without an invoice file

BillCraft imports PDFs and e-invoice files from emails, and photos or scans of an invoice as PNG or JPEG. An image counts
if the email points to an invoice and both sides of the image have at least 600 pixels. Images that the text of the email
shows, such as a logo or a signature, are left out.

Other emails can point to an invoice too, for example with a link, a ZIP file or only text. The Inbox lists them under
**Emails without an invoice file**, with the reason. Get the invoice yourself and add it with **Upload scan**, then
choose **Dismiss**. BillCraft never opens a link from an email, and it does not look into ZIP files.

- **What points to an invoice:** the subject, the name of a file or a sentence such as "Your invoice is ready". In a
  newsletter, the word in the subject is not enough. Answers to an email are not listed.
- **How much is read:** the first 32 KB of an email without a file.
- **Errors:** an email that the mail server did not return is read again by the next run, and the run log says so.
- **Older emails:** choose **Advanced → Read emails again** in the integration, with a date if you like.

## Invoice or credit note?

Uploads, scans and PDFs from emails are saved as invoices at first, and most plugins do the same with documents from
websites. BillCraft reads their text and looks for signs of a
credit note before it exports them or sends them to the ERP:

- a title such as **Gutschrift**, **Stornorechnung** or **Credit note** on the first page
- a negative total
- e-invoice data that says so

If there is a sign, the document shows the question **Invoice or credit note?** with the words and the page. It is also
listed under **Open Issues**. Until you answer, it is not exported, not part of a monthly export and not sent to the ERP,
also not by hand. BillCraft never changes the type by itself, because a customer can also write a "Gutschrift" to pay the
supplier, and that is an invoice. It remembers your answer and does not ask again. Changing the type of a document is an
answer too.

- **Text that can't be read.** The document is not held back, because otherwise nothing could be exported without the
  tools that read PDFs. The document says that the type was not checked.
- **Documents from before this version.** They are not held back. To check them, choose **Check older documents for
  credit notes** under **Open Issues**. This covers all accepted invoices.
- **Invoices from websites.** A document that the website itself calls a credit note stays one, without a question.
  BillCraft saves the total without a minus, also after the answer **Invoice**. If the invoice really is over a negative
  amount, add the minus in the document.

## The same invoice from two sources

A supplier can email an invoice that a plugin also downloads from the website, often as a slightly different PDF.
Identical files are recognized by their content: the second one is not saved, and the run log names the first. For other files, BillCraft compares the invoice numbers of emails,
uploads, scans and collected documents in the organization, without spaces and punctuation. For collected documents, it
also reads the number in the PDF, because some websites use another ID. It asks **Is this the same
invoice?** in these cases:

- The vendor and the number are the same. If BillCraft only read the number in the PDF, a different
  date rules the question out, because the number can be a customer number.
- The number, the date and the total are the same, but the vendor is missing or another one.

The number of a mailed or uploaded document is compared as soon as BillCraft read it in the text, and again when
somebody corrects it. The question shows both documents, what differs, and whether one of them was already exported or
sent to the ERP. You keep one of them, or say that they are different invoices, which BillCraft remembers. A document that
you don't keep goes to the trash, where you can restore it. BillCraft never deletes one by itself.

- **Until you answer.** The later document waits in the Inbox. Auto Accept does not take it, and it is not exported, not
  part of a monthly export and not sent to the ERP. If the later one already left BillCraft, the earlier one waits.
- **No question.** An invoice and a credit note with the same number are not compared. The same number and vendor with
  another date and also another total counts as a new invoice, for example when numbers start again each year.
- **Documents from before this version.** New documents are compared with them, but old ones are not compared with each
  other until one of them changes.

## Invoices that are much higher than usual

BillCraft compares the total of an invoice with the earlier accepted invoices of the same vendor in the same currency. If
it is at least 30 % higher than usual, the Inbox and the invoice say so, with the usual amount and the difference. It is
only a notice: the invoice can be accepted, exported and sent to the ERP as always.

- **What is usual.** The middle amount of up to six of the latest invoices. It takes at least three. If the totals of a
  vendor vary a lot, there is no notice.
- **Several contracts.** If a vendor has contracts with different prices, BillCraft uses the one with the nearest price. If
  the invoice has tags, for example for a building, it is compared with the invoices that have the same tags.
- **Longer service periods.** A yearly statement is not compared with monthly invoices if its service period is known,
  because you saved it or the PDF shows it.
- **After an increase.** Once an invoice with the new price is accepted, the next ones with about the same price get no
  notice.
- **Left out.** Credit notes, documents that may be credit notes, and everything else that is not an invoice.
- **Accepted without a person.** An invoice from a website or one that Auto Accept took is listed under **Open Issues**
  as **Higher than usual**, for 90 days after its date or until you acknowledge or ignore it.

Under **Settings → General** you choose from how many percent an invoice is pointed out (5 to 1000, or 0 to turn it off).
[Auto Accept](#auto-accept) always leaves such invoices in the Inbox. If the reason ends, for example because the service
period is read later, it goes on. For one vendor, choose **Vendors → Edit → Much higher invoices → Do not point out**.

## Accepted invoices without a total

Some websites do not tell the total of an invoice, and nobody sees such an invoice in the Inbox. Without a total, it
can't be sent to the ERP. **Open Issues** lists these invoices under **No total**.

Choose **Fill in totals** there. BillCraft reads the totals and currencies in the PDFs and shows each one with the line
it was printed in. Compare them with the PDF, correct or untick what is wrong, and save. Nothing is saved before that.

- **No clear total.** If a PDF shows several totals or none, the field stays empty and you can enter the total yourself.
- **Credit notes.** Their total is saved without a minus, because the type already says that it is a credit note. If the
  total of an invoice is negative, the field stays empty, because the document may be a credit note.
- **After saving.** The invoices are not sent by this step itself. If automatic sending to the ERP is on, it
  can take those that it was waiting for.
- **Up to 200 invoices** are shown at once. Those whose PDF shows a clear total come first. Open the list again for the rest.

## E-invoices

Some invoices carry their data in a form that a program can read. BillCraft reads ZUGFeRD and Factur-X, where the
data is inside the PDF, and XRechnung and Peppol files, which are XML files in the UN/CEFACT CII or the UBL format.
Nothing leaves your computer for this.

- **PDF with data inside.** Read when BillCraft reads the text of a PDF. PDFs that were read before this version are
  not read again.
- **Older emails.** Emails with only an XML file were skipped before this version. To get them, open the integration
  and choose **Advanced → Read emails again**.
- **XML and PDF in one email.** They become one document when they have the same file name, when the PDF's name
  contains the invoice number, or when they are the only two such files. BillCraft keeps the XML file beside the PDF,
  and backups include it. Exports send only the PDF. For uploads, only the file name and the invoice number count.
- **XML without a PDF.** BillCraft makes a readable PDF page from it and attaches the original XML file to that PDF.
  Large files are limited to 10 MiB.

The number, date, supplier, VAT number, total, due date and accounts from the data are suggested before values that were
read from the page, and their source is shown as **E-invoice**. You still review them as before.

For PDFs from emails, valid data makes the document an invoice. It is **Not sure**, and never accepted automatically,
when the data says that it is a credit note or a pro forma invoice, when the total is negative, when the data can't be
read, or when the text of the PDF does not show the same number and total. The run log names an XML file that could not be read.

## The Inbox review

The Inbox shows the document next to the form, with a box around each value that BillCraft finds on the page.
A green box is a value that a field already uses. A **Page** link beside a field shows the place of its value,
and **Show PDF** shows the original file. On a small screen, the document is above the form.

There are three ways to fill a field from the page:

- Click the field, then click its value on the page. Values that fit the field are highlighted.
- Click a value on the page and choose the field for it.
- Drag a value onto a field. The fields that take it are marked, and a closed section opens when you hold the
  value over it. This needs a mouse.

BillCraft converts the value for the field, such as `17. Dezember 2026` to a date. It refuses a value of the wrong
kind, such as a name for a due date. **Undo** takes back the last value. A picked value counts as entered by you, so
a later suggestion does not replace it, and picked payment details must be saved like typed ones. Line items and
printed payment accounts can't be filled this way.

This needs Poppler, and Tesseract for a scan. Without them, or while the text of a new PDF is not read yet, the
Inbox shows the original file. Only the first 20 pages can be used.

- Questions that need an answer, such as "Is this a credit note?", are at the top. So is the notice about vendor
  details that differ from the invoice.
- A value from the document is only offered below a field if the field has something else.
- **How it is paid** says whether you transfer the amount, the vendor collects it by direct debit ("Lastschrift"), or it is
  already paid. BillCraft fills it in from a clear sentence, a label such as "Zahlungsart" or the e-invoice data. An
  invoice that prints an account and says nothing else is a transfer. Offers and conditions, such as "You can also pay by
  direct debit", and sentences that contradict each other leave it at **Not clear yet**, and the sentence is shown at the
  top. The same goes for deposits, an amount or a due date that is still open next to "paid", payment by card and e-invoice data that says something else
  than the page. Your choice counts once you save or accept the invoice.
- A vendor can have a usual way to pay: **Usually paid by** under **Vendors → Edit**. A new invoice starts with it if the
  document says nothing clear, and the field then shows **Vendor default**. A printed account alone is not clear,
  because vendors print it on direct debits too. If the document says something else, asks for a transfer, still expects
  money, or could not be read completely, the invoice stays at **Not clear yet** and says why. For a vendor that is usually paid
  by transfer, any mention of a direct debit, a card or an earlier payment is enough for that.
- If you choose something else than usual, BillCraft offers to remember it for new invoices of the vendor. It never does so
  by itself. Invoices that you saved or accepted stay as they are. An invoice that is accepted without your review has no
  saved choice, as before. If you assign another vendor, its default replaces the one of the previous vendor.
- For **Direct debit** and **Already paid**, the bank details are folded away, because the printed account can be your own.
  There is no QR code to pay, and the ERP gets only bank details that you confirmed. The choice itself is not sent to the
  ERP and never counts as a payment. It only changes what **Open Issues** says about an unpaid invoice.
- The payee is shown only if it is not the vendor, for example a factoring company. Check then why somebody else gets the
  money. A legal form such as "GmbH" makes no difference.
- **Payment** has one set of bank details. **Confirm account** saves what the document says as reviewed
  payment details. If the document has different values, BillCraft says so and offers no confirmation.
  **Edit** opens your own values, the comparison of printed and QR values, and the printed payment accounts.
- Line items and tax, vendor details, bill-to details and other fields are in closed sections with a short
  summary. A section says so if one of its values differs from the document.
- **Required fields.** An invoice needs a vendor, an invoice number, a date, a total, a currency and **How it is paid**. A
  credit note needs no way to pay, a receipt and an outgoing document neither, and a document of the type **Other** needs
  nothing. Empty ones are marked and listed next to **Accept**, which only works once they are set. **Save** always works.
  **Accept** in the list opens the invoice instead if one of these values is not saved yet, so that you see
  what BillCraft filled in. Invoices that are accepted without a person, such as those from a website or through Auto
  Accept, are not held back, nor are PDFs that you add under **All Invoices**. **Edit** marks what they lack.
- **Save** saves the invoice and changed payment details. **Accept** saves them too and then accepts the
  invoice. It never confirms bank details that you have not confirmed. If saving fails, the invoice stays
  in the Inbox.

**All Invoices** shows an accepted invoice with its most important values, and its buttons stay at the top.
**Edit** opens the same form as in the Inbox in a window beside the document. **Save** closes the window.
If you close it without saving, BillCraft keeps your changes until you reload the page, and the invoice
offers to continue or discard them.

## Places that BillCraft remembers

Some invoices have labels that BillCraft does not know. Fill in or correct the value once and accept the invoice. BillCraft
then remembers where it is printed, for example "one line below Belegkennung", and fills it in on the next invoice of the
same vendor. The field shows **Learned** and the page.

- **What it learns.** The invoice number, date, total, currency, due date, subtotal and service period. It never remembers
  an IBAN or other bank details. Credit notes and e-invoice data teach nothing.
- **How it learns.** Only from a person who corrects a value in the web interface, never from a program or Auto Accept. If the value is printed
  once, typing it is enough. An amount that is printed several times has to be clicked on the page, so that BillCraft knows which one you mean.
  A total without a label below a table is not learned, because the next table can have more rows.
- **What it keeps.** Labels, other texts on the first page without digits, such as names, and the place, but no numbers, days, amounts or bank details. This stays in BillCraft. It works
  after the text was read, so it is the same for every text recognition and for scans, and nothing of it is sent to a service.
- **Several layouts.** A vendor can have up to ten, then a new one replaces the oldest. That is for example for monthly bills and the yearly statement. If an invoice looks different from
  all of them, nothing is filled in from them.
- **Contradictions.** If the page clearly names another value, the field stays empty and shows both. Choose one of them.
  E-invoice data always comes first.
- **Wrong places.** After two corrections in a row, BillCraft forgets a place. You can also remove it under **Vendors →
  Edit → Remembered places**.
- **Auto Accept** uses these values too, once you accepted two more invoices with them unchanged. The
  other amounts must fit too, because a value can be the price of a single service: the total is the largest amount and not the first one, and
  the subtotal and a printed tax make the total. And if an email attachment has neither an invoice number nor a total with a label that
  BillCraft knows, it stays **Not sure** and waits for you.

To try it, add [Test invoices](setup.md#test-invoices) with a monthly series. Some suppliers have such a layout.

## Invoice fields and payment details

In the Inbox, invoice OCR can prefill missing vendor, invoice ID, issue date, total and currency
for review. Page buttons open the evidence. Save the invoice to keep the reviewed values.
Mistral proposes invoice fields with supporting page text. Azure, Google Document AI, Docling
and local PDF text use recognizable invoice labels. Existing values and fields you edit or
clear take precedence. The Vendor details section can also suggest the issuer's address, VAT ID,
tax ID, email, phone and website. Save stores these on the invoice. The organization’s vendor
directory and email matching rules are managed separately.

If the invoice has details that its vendor does not have, or has in another way, a notice lists them. It
compares the email, website, address, tax ID, VAT ID and IBAN. Tick the ones to take over and choose **Update
vendor**. Missing details are already ticked. The vendor's name never changes. To keep the vendor as it is, accept
the invoice without updating.

A vendor can have **several bank accounts**: one default account and others. If an invoice shows an IBAN that is not saved,
**Update vendor** adds it next to the saved ones, or replaces the default one if the vendor no longer uses that. BillCraft
asks again before it does either: check with the vendor first, because criminals send invoices with their own IBAN. You
can also enter accounts under **Vendors → Edit → Bank accounts**, for example one from which the vendor collects
money and that is on no invoice. Every saved IBAN counts as known, for Auto Accept, the warning about another IBAN and the
QR code to pay. With the [vendor sync](financial-integrations.md), the ERP gets them too, and uses them to match bank
bookings with invoices.

To join two vendors that are the same company, open **Vendors** and choose **Merge** next to the one that stays.
Select the duplicate, choose which details to keep where the two differ, and confirm. Its invoices, tagging rules,
sender addresses, email domains, remembered decisions and ERP mapping move, and the duplicate is removed. BillCraft
never merges vendors by itself, and a merge cannot be undone. Invoices in the Inbox stay there. Both names stay known
under **Other names**, and the IBANs of both stay saved, so new invoices with the old spelling belong to the vendor that stays. A name and an address
from different company register entries cannot be combined, because a vendor shows one source.

The same form in Inbox and Invoices also covers due date, payment terms, purchase
order and project, bill-to details, line items, subtotal, outstanding balance and a
multi-rate tax breakdown. Add or remove rows as needed. Review suggested values
against the source page, especially when an invoice continues onto another page.
Invoice **Save** records the details, including fields you clear and sections you empty.

The **service period** says when the goods or services were provided. BillCraft suggests it only from a
printed label such as "Leistungszeitraum", "Leistungsdatum" or "Service period", and never from the
invoice date. A printed month or year becomes its first and last day. Enter the same date twice for
a single day. If an invoice prints several periods, BillCraft says so and suggests none for the whole invoice;
line items can have their own. The period of the whole invoice is sent to the ERP with the draft.
The invoice list for API clients has the periods of the invoice and its line items. It does not affect the due date or the month of an export. For
invoices analyzed by an earlier version, choose **Analyze** to get a suggestion. These fields stay
visible with a custom invoice template, because BillCraft reads them itself.

BillCraft asks whether a document is a **credit note** if its heading says so, for example "Gutschrift",
"Rechnungskorrektur" or "Credit note", or if its total is negative. It never changes the type itself,
because in Austria and Germany a "Gutschrift" can also be an invoice that the customer writes for the
supplier. For a credit note, BillCraft suggests the **credited invoice number** only from printed words
such as "Gutschrift zu Rechnung Nr." or "Original invoice". If a document names several invoices, the
field stays empty.

Enter decimal values with a dot and without grouping separators. BillCraft preserves
their precision in review. The invoice total retains its existing numeric export
representation.

**Printed payment accounts** are saved with the invoice and can contain multiple accounts,
each with its own bank name, method and reference. **Payment** has the
separate transfer review. The invoice total and outstanding balance remain visible
independently of the transfer amount.

The payment panel also shows bank details and transfer references printed in the body or footer
of an ordinary invoice. Review the source page before adopting them. An ordinary invoice can
show an IBAN and BIC without a separate slip. Direct-debit or prior-payment text
suppresses a suggested transfer amount. It also triggers a review message until it is chosen how the invoice is paid.

The panel distinguishes an ordinary invoice, an invoice with an attached printed payment slip,
and a standalone payment slip. Unreadable or incomplete page coverage is shown as uncertain.
An invoice's QR code alone does not classify it as a printed slip.

For each instruction, the panel shows printed payee, IBAN, BIC, amount to pay, currency, structured
reference and remittance text alongside independently decoded EPC/SEPA and Swiss QR-bill values. **View source**
and each **Page** button open the original page; a supported region is highlighted when
available. A link also opens the original PDF. Blank, absent, unreadable, unsupported and invalid
values remain distinct. A value present only in QR does not count as printed evidence.

Conflicting values are marked for review. Choose **Use printed** or **Use QR** per field, or
enter your own values. These actions change a local draft; **Save** explicitly
saves it. Clearing a field is a deliberate user decision and survives future analysis. Analysis
never overwrites your draft or saved choices. If another tab saves first, your save is rejected
and your draft is retained so you can compare it with the latest saved review.

Payment values are separate from invoice vendor, invoice ID, total and currency. A blank
payment amount is never filled from the invoice total. Saving payment details never initiates
a payment, accepts an Inbox document, changes tags, queues an export, or changes export state.
**Save** and **Accept** save the payment details together with the invoice.

Source snapshots are retained with saved review choices and portable document backups.
Machine analysis is a rebuildable cache and is not included in portable backups; after restore,
you can explicitly analyze the original PDF again. Your saved values remain available even if
new analysis or provider configuration no longer matches their source evidence.

## QR code to pay

Once the payment details are confirmed and saved, **Show QR code to pay** under the payment details opens an EPC QR code
for a SEPA credit transfer, with the same values as text next to it. Scan it with your banking app and compare the values
there before you approve the payment. BillCraft draws the code itself, sends the payment data to no other service and never
starts a payment.

If there is no code, the page says why:

- **Missing or unsuitable details.** The code needs a confirmed IBAN, an amount to pay and euros. Without a saved
  payee, it has the name of the vendor and says so. The invoice total
  never replaces a missing amount to pay. An account outside the European Economic Area also needs the BIC, and one
  outside SEPA gets no code.
- **Another IBAN.** The IBAN is not one of those saved for the vendor, or the vendor has other bank details in the ERP and
  nobody has decided which ones are right.
- **Nothing to pay.** The invoice is saved as **Direct debit** or **Already paid**, or it is paid, cancelled or without an open amount in the ERP. Credit notes and ignored documents
  have no code either, and neither has an invoice while a question is open: whether it is a credit note, or the same
  invoice as another document.
- **Contradictions.** The amounts, payments and bookings in the ERP do not fit together, or a part is paid and the ERP does
  not report the rest.

The code never asks for more than the saved amount or the open amount in the ERP. If the two differ, it says so. If no
amount is saved and a part of the invoice is settled, it asks for the open amount. If a part is settled and the saved amount
is less than the invoice total, check whether that amount was already paid; BillCraft cannot tell. If the vendor has no saved IBAN,
BillCraft says that it could not compare the account. If BillCraft
does not know whether the invoice is paid, for example without an ERP, the code is still offered with a warning. A code has
room for either the structured reference or the remittance text. If both are saved, it has the reference.

## Pay several invoices at once

**Pay Invoices** lists the accepted invoices that are saved as **Transfer** and not yet paid, sorted by the next deadline.
Choose invoices, the account that pays and the execution date, and check the total. **Create file** then saves and
downloads one SEPA credit transfer file (pain.001). Upload it to your online banking and approve it there.

BillCraft creates the file itself and never sends it to a bank. An invoice in a file does not count as paid. Only the ERP
reports payments. Creating a file, taking it back and changing the accounts need the right to edit, and
only a person in the web interface can do it, no key or program.

- **Same rules as the QR code.** An invoice that could not have a [QR code to pay](#qr-code-to-pay) cannot be in a file
  either, and **Left out** says why. So only confirmed IBANs get into a file, and never while it is open which IBAN is
  right, or whether the invoice is a duplicate. If the ERP has less open than the saved amount, the file has the lower
  amount. Warnings, such as a vendor without a saved IBAN, are shown in the list. **Choose all** skips these invoices. If
  you choose one yourself, you have to confirm that you checked it.
- **What you saw is what you get.** If the payee, IBAN, amount or a warning changed since the list was loaded, BillCraft creates no
  file and shows the list again.
- **Cash discount.** BillCraft reads a clear cash discount ("3 % Skonto bis 12.12.2026", "2 % within 10 days") and e-invoice
  data. If the text is not clear, for example with two steps or for a part of the invoice, the field stays empty
  and the invoice says so. You can enter a percentage or an amount and its last day under **Edit**. The list shows the last day and the lower
  amount and uses it if the execution date is not later. You can choose the full amount instead. There is no discount if a part of the
  invoice is already paid. The discount only lowers the amount in the file. Book the difference in the ERP, or the invoice stays
  partly paid there. An invoice that was accepted without saving the discount, for example with an earlier version, says so in the list.
- **Only once.** An invoice in a file is marked with its date, **Choose all** skips it, and paying it again needs your confirmation.
  If you did not upload a file, choose **Not uploaded** to take it back. Delete it at the bank first if it is already
  there. The QR code of an invoice in a file warns you too.
- **Execution date.** Weekends and bank holidays of the European payment system are refused, because banks don't transfer
  on these days.
- **File version.** Each account has its own. The default is pain.001.001.09 from 2019. If your bank refuses it,
  choose pain.001.001.03 from 2009 under **Edit accounts**. Both are checked against the official format, but not every bank
  accepts every detail, so start with one small invoice.
- **Letters.** The file has only letters that every bank accepts, such as "ae" for "ä" and "e" for "é".

## Customize the Mistral invoice template

Install Mistral OCR and open its settings under **Settings → Plugins → Text recognition**, then open
**Invoice template**. The factory template includes the full set of supported fields.
Remove fields you do not need, restore individual fields with the dropdown and **Add field**,
or use the arrows to change their order. The editable invoice uses the same selection in the
Inbox and Invoices. In the Inbox, the order applies within each section. Previously saved data remains available if you add a hidden field back.

**Reset to factory defaults** restores the full advanced template. Use **Save**
to apply a reset or any other edits. The new field selection applies to subsequent
Mistral requests. To refresh suggestions for an existing invoice, use its **Analyze** button.
Printed transfer and QR review remain available with their own fields. Other OCR providers
use the standard BillCraft review layout.

## Limits

Printed suggestions use the OCR provider selected for the organization. Mistral OCR 4.1
annotations are checked against supporting text within the named slip on the specified page. Azure Document
Intelligence layout and Google Enterprise Document OCR provide text/geometry; explicit printed
German/English payment-form labels are interpreted locally, without another cloud model call.
Inspect the original page to verify the OCR result. IBAN validation checks the checksum,
national length and account format. For printed and manually entered amounts, validation removes
whitespace before checking decimal syntax and dot-separated thousands groups such as `1.234,56`.
Spaces therefore do not enforce grouping. Monetary comparison uses exact decimal values. Invalid
printed suggestions retain their source text for inspection.
Previously saved values remain visible and can be corrected or cleared in review.

ZXing decodes QR symbols locally. When Mistral provides a QR location, BillCraft may use it
to crop the original rendered page for another local scan. The decoder supplies the payload
and the highlighted region used for review.

QR decoding is local, works with printed OCR disabled, and scans rendered pages even when the PDF
has native text. The exact decoded bytes and their page region are retained with QR evidence.
If printed OCR is unavailable on retry, review pairs the new QR scan with printed evidence
cached for the same document and OCR configuration, when available. A single slip and a single QR on the same
page are shown as an unverified comparison. Check the original page to see whether the QR
belongs to the slip. Multiple forms or codes are kept separate for review. If QR scanning
times out, review still shows the printed suggestions and flags the pages that need checking.
Swiss QR-bill payloads are validated against SIX v2.4. Legacy combined addresses and EUR
QR-IBAN/QRR combinations are shown as unsupported. Unrelated, unsupported, invalid, unreadable
and Swiss notification-only codes are shown for inspection without adoptable payment fields.
Malformed optional Swiss billing data is flagged while valid payment fields remain available.

The repository includes synthetic Austrian-style forms, raster/rotated/degraded variants and
a printed-versus-QR amount conflict. These verify the integration and comparison logic;
representative real-provider accuracy must be measured on approved anonymized documents.

Azure/Google label interpretation abstains on unfamiliar forms or ambiguous field association.
Multiple slips on a page retain separate headings but require manual field mapping. A separate
value line needs a structural link to its label, such as a table row. An ambiguous adjacent
line is marked unreadable. Google geometry referring to transformed/deskewed page images is shown as
whole-page evidence until it can be mapped to the original page. All providers share the same
IBAN/decimal checks, QR comparison, manual-edit protections and export isolation.

### Local OCR

The included Local OCR plugin finds printed labels such as "IBAN" or "Betrag" in the text of the PDF, and
reads scans and large images with Tesseract. A value must be close to its label. If the gap is wider than a fifth of the
page, the field stays empty, because the value can belong to another column. If a page has a row that is partly text and
partly an image, for example a printed label with a scanned value, BillCraft suggests nothing from that page and says so. With the 14 synthetic documents of the [benchmark](mistral-ocr-benchmark.md#recorded-local-result),
it found 7 of 8 printed slips, 32 of 39 filled slip fields and no wrong value. It missed the slip on a page that was
scanned sideways, and two fields on a poor scan. These documents are few and simple, and real forms vary more.
So always compare the suggestions with the source page.

Docling Serve is also available for a local comparison. Its standard-pipeline text and layout
use the same conservative label interpretation as Azure/Google. Docling provenance determines
source pages and regions, including bottom-left coordinates. Partial conversions or ambiguous
table provenance are marked uncertain. Configure the service and its local OCR preset first;
see [setup](setup.md#docling-comparison-adapter).

An organization can set a monthly page cap across providers. A full new PDF submission reserves
its pages before upload; cached results and resumed Azure operations are excluded. Explicit
retries and failed/uncertain submissions consume allowance. A cap failure leaves saved values
available; raise the cap or retry explicitly next UTC month. The cap is independent of payment
review and export state. See [page cap details](setup.md#monthly-ocr-page-cap).
