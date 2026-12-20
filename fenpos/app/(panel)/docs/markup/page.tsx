import { CodeBlock } from "@/app/(panel)/docs/code-block";
import { ContentsRail } from "@/app/(panel)/docs/contents-rail";
import { DocSection } from "@/app/(panel)/docs/doc-section";
import {
	Aside,
	acceptedImageFormatsClause,
	allowedHostsClause,
	Col,
	DocLink,
	ErrorRef,
	Mono,
	P,
	remoteLimitLead,
	remoteLimitTrail,
	Split,
	schemeClause,
	seconds,
} from "@/app/(panel)/docs/prose";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { MAX_IMAGE_DIMENSION, maxAssetBytes } from "@/lib/assets/asset-service";
import { BUNDLED_LOGO_WIDTHS } from "@/lib/assets/bundled-logo";
import { MAX_REMOTE_IMAGE_BYTES, remoteFetchTimeoutMs } from "@/lib/assets/fetch-remote";
import { requirePagePermission } from "@/lib/auth/require-permission";
import { BarcodeSystem } from "@/lib/domain/enums";
import { describeBytes } from "@/lib/format/bytes";
import { IMAGE_LIMITS } from "@/lib/link/protocol";
import { maxRemoteReferences } from "@/lib/markup/resolve-images";
import { booleanSetting, enumSetting, integerSetting, stringSetting } from "@/lib/settings/settings-service";

export const metadata = { title: "Markup" };

/**
 * The sections, declared once.
 *
 * The contents rail and the sections themselves both read this, so a heading cannot be renamed
 * into a rail entry that no longer matches it or an anchor that goes nowhere.
 */
const SECTIONS = [
	{ id: "markup", title: "Markup", note: "What one line of data may contain" },
	{ id: "variables", title: "Variables", note: "Values substituted into markup when a job compiles" },
	{ id: "blocks", title: "Blocks", note: "Symbols and images the printer draws itself" },
	{ id: "layout", title: "Layout", note: "Boxes, tables and gauges the server draws" },
	{ id: "charts", title: "Charts", note: "Bar, line, pie and scatter" },
	{ id: "fonts", title: "Fonts", note: "The printer's fonts and your own" },
	{ id: "spacing", title: "Margin and pad", note: "Room around anything printed as dots" },
] as const;

/**
 * Common `date-fns` patterns a `DATETIME` variable might carry, and what each prints.
 *
 * Rendered against a fixed Wednesday (2026-08-26) in `en-US`, which is why `cccc` and `EEEE`
 * agree here, see the aside beside this table for when they do not.
 */
const DATE_PATTERNS: { pattern: string; example: string }[] = [
	{ pattern: "yyyy-MM-dd", example: "2026-08-26" },
	{ pattern: "dd.MM.yyyy", example: "26.08.2026" },
	{ pattern: "HH:mm", example: "14:05" },
	{ pattern: "h:mm a", example: "2:05 PM" },
	{ pattern: "cccc", example: "Wednesday, the standalone day name" },
	{ pattern: "EEEE", example: "Wednesday, the inflected form in some locales" },
	{ pattern: "MMMM d", example: "August 26" },
];

/** Markup tags, in the order they are worth learning. */
const TAGS: { syntax: string; meaning: string }[] = [
	{ syntax: "<bold>…</bold>", meaning: "Emphasis." },
	{ syntax: "<underline>…</underline>", meaning: "Underline. weight=2 selects the heavier weight." },
	{ syntax: "<invert>…</invert>", meaning: "White on black." },
	{
		syntax: "<size width=2>…</size>",
		meaning: "Character multipliers, 1–8. width and height each; one alone leaves the other at 1.",
	},
	{
		syntax: "<text font=b>…</text>",
		meaning: "A face: a or b for the printer's own, or a stored font's name, drawn size dots tall. See Fonts below.",
	},
	{ syntax: "<align to=center>…</align>", meaning: "left, center or right. Must enclose the whole line." },
	{
		syntax: "<wrap>…</wrap>",
		meaning:
			"Break this line at the paper width, whatever the printer's default is. Must enclose the whole line, like <align>.",
	},
	{
		syntax: "<nowrap>…</nowrap>",
		meaning: "Print this line as written. Must enclose the whole line, like <align>.",
	},
	{
		syntax: "<fill>",
		meaning:
			"Pad to the paper's width, so what follows sits at the right margin. char=. repeats a dot instead of a space. Several on one line split the space evenly.",
	},
	{
		syntax: "<check state=on>",
		meaning:
			"A checkbox, drawn at the height of the words beside it. state=on crosses it. Shares its line, and is drawn by this server rather than printed, since no codepage carries an empty square.",
	},
	{
		syntax: "<list style=number start=1>…</list>",
		meaning:
			"A list of the items it holds, marked with dash, number, letter or check and counted from start. Opens at the start of a line and closes at the end of one, and holds items and nothing else. A list written inside an item nests under it.",
	},
	{
		syntax: "<item done=on>…</item>",
		meaning:
			"One entry of a list, printed on a line of its own behind its marker; a wrapped entry continues under its own text. done crosses the box of a check list and applies to no other style.",
	},
	{
		syntax: "<hr char=*>",
		meaning:
			"A rule across the paper, drawn with char or a dash. Must be alone in its line, and the codepage has to be able to print the character.",
	},
	{
		syntax: "<qr>…</qr>",
		meaning: "A QR code. size=8 sets the module size, 1–16, default 6. ASCII only. Must be alone in its line.",
	},
	{
		syntax: "<barcode type=EAN13>…</barcode>",
		meaning:
			"A linear barcode. UPCA, UPCE, EAN13, EAN8, CODE39, ITF, CODABAR, CODE93 or CODE128, each with its own content rule. Must be alone in its line.",
	},
	{
		syntax: "<pdf417>…</pdf417>",
		meaning:
			"A PDF417 symbol. level=4 sets the error-correction level, 0–8, default 1. ASCII only. Must be alone in its line.",
	},
	{
		syntax: "<image>name</image>",
		meaning:
			"A stored image, by name, or an http(s) URL. width=50 sets the printed width as a percentage of the paper, 1–100, default 100. May share a line with text.",
	},
	{
		syntax: "<drawer>",
		meaning: "Pulse the cash drawer on pin 2. pin=5 uses the other pin. Prints nothing, so it may share a line.",
	},
	{
		syntax: "<feed lines=3>",
		meaning:
			"Advance the paper, 1–255 lines. Before a <cut> it leaves that many blank lines, since the cut feeds what is printed past the blade first. The Tools preview's Show feed lines switch draws each of them.",
	},
	{
		syntax: "<cut>",
		meaning:
			"Cut the paper. mode=partial leaves a tab. It feeds the last printed line past the blade before it cuts, so a <feed lines=N> written before it leaves N blank lines under that line.",
	},
	{
		syntax: "<box>…</box>",
		meaning:
			"A framed region around the lines it encloses, sized by width, drawn with border and padded inside it by pad, in dots. Opens at the start of a line and closes at the end of one.",
	},
	{
		syntax: "<table>…</table>",
		meaning:
			"A grid of rows, sized by width and drawn with border, its rules thickened every group of them. Holds rows and nothing else.",
	},
	{ syntax: "<row>…</row>", meaning: "One row of a table. Holds cells and nothing else." },
	{
		syntax: "<cell>…</cell>",
		meaning: "One cell of a row, sized by width, padded by pad and its content placed by align, valign and shade.",
	},
	{
		syntax: "<chart type=bar>…</chart>",
		meaning:
			"A chart of the series it encloses, drawn as bar, line, pie or scatter, sized by width and height, captioned by title and shown with a legend.",
	},
	{
		syntax: "<series>…</series>",
		meaning:
			"One series of a chart, its values written as a comma-separated list, drawn with pattern and marker. name=Sales names it for the legend; quote a name with a space.",
	},
	{ syntax: "<labels>…</labels>", meaning: "A chart's category labels, as a comma-separated list." },
	{ syntax: "<bar value=38>", meaning: "A gauge filled to a percentage, 0–100, as wide as width asks for." },
	{
		syntax: "&lt;, &amp;, &lbrace; and &quot;",
		meaning:
			"A literal <, &, { or \". They work in text, in what a block encloses and inside attribute values, so <fill char=&quot;> fills with quotes. Any other ampersand is literal text. &lbrace; only matters once a variable's braces are in play, see Variables below.",
	},
];

/**
 * What each symbology will accept, as `<barcode>` enforces it.
 *
 * Keyed by the symbology set itself, so a symbology added to `BarcodeSystem` fails to compile
 * until it is described here, the alternative being a table that quietly goes one row short. The
 * wording restates `BARCODE_CONTENT_RULES` in `lib/markup/blocks.ts` rather than reading it,
 * because those functions return refusals ("EAN13 requires exactly 13 digits") and a reference
 * reads better stating what is allowed than what is not.
 */
const SYMBOLOGY_CONTENT: Record<BarcodeSystem, string> = {
	UPCA: "Exactly 12 digits.",
	UPCE: "7 or 8 digits, the first of them the 0 that names the number system.",
	EAN13: "Exactly 13 digits.",
	EAN8: "Exactly 8 digits.",
	CODE39: "Digits, A–Z, spaces and -.$/+%",
	ITF: "An even number of digits: it encodes them in pairs.",
	CODABAR: "A, B, C or D at each end, with digits and -$:./+ between.",
	CODE93: "Digits, A–Z, spaces and -.$/+%",
	CODE128: "Any non-empty ASCII text, taken literally.",
};

/**
 * `box`, `table` and `cell`'s own attributes, with the value this server draws when one is left off.
 *
 * `row` takes none, so it has no row here; `table.group` has no fallback at all, since leaving it
 * off draws no thickened rule rather than drawing one at some assumed spacing.
 */
const LAYOUT_ATTRIBUTES: { tag: string; attribute: string; values: string; fallback: string }[] = [
	{ tag: "box", attribute: "width", values: "1–100%", fallback: "100" },
	{ tag: "box", attribute: "border", values: "single, double, thick, none", fallback: "single" },
	{ tag: "box", attribute: "pad", values: "0–240 dots, 1 to 4 sides", fallback: "6 on every side" },
	{ tag: "table", attribute: "width", values: "1–100%", fallback: "100" },
	{ tag: "table", attribute: "border", values: "single, double, thick, none", fallback: "single" },
	{ tag: "table", attribute: "group", values: "1–50 rows or columns", fallback: "none" },
	{ tag: "cell", attribute: "width", values: "1–100%", fallback: "an equal share of what is left" },
	{ tag: "cell", attribute: "align", values: "left, center, right", fallback: "left" },
	{ tag: "cell", attribute: "valign", values: "top, middle, bottom", fallback: "middle" },
	{ tag: "cell", attribute: "shade", values: "none, light, dark, black", fallback: "none" },
	{ tag: "cell", attribute: "pad", values: "0–240 dots, 1 to 4 sides", fallback: "the table's pad" },
];

/**
 * Every tag that takes `margin` and `pad`, and what the two mean on it.
 *
 * `pad` is room inside a border: inside a box's own, and inside each of a table's cells. No other tag
 * draws one to be inside of, so everywhere else it is room outside the ink, added to the margin.
 */
const SPACING_TAGS: { tag: string; margin: string; pad: string }[] = [
	{
		tag: "<box>",
		margin: "Room outside its border. Side room narrows the box, and its width is a share of what is left.",
		pad: "Room between its border and what it holds. 6 dots a side when left off.",
	},
	{
		tag: "<table>",
		margin: "Room outside its border. Side room narrows the table, and its width is a share of what is left.",
		pad: "Room inside every cell, between its rules and what it holds. 6 dots a side when left off.",
	},
	{
		tag: "<cell>",
		margin: "Not taken. A cell's edges are the table's rules.",
		pad: "Room inside this cell alone. Each side it sets replaces the table's pad on that side.",
	},
	{
		tag: "<chart>, <bar>",
		margin: "Room outside the drawing. Side room narrows it, and its width is a share of what is left.",
		pad: "Added to the margin.",
	},
	{
		tag: "<hr>",
		margin:
			"Room around a drawn rule: one inside a block, or inside a <text> in a stored font. Anywhere else the printer prints it as characters, and room is refused.",
		pad: "Added to the margin, under the same rule.",
	},
	{
		tag: "<image>",
		margin: "Room around it. On a line of its own a negative side trims that much blank paper off its edge, never ink.",
		pad: "Added to the margin.",
	},
	{
		tag: "<qr>, <barcode>, <pdf417>",
		margin: "Room around the symbol. The printer draws it, so a negative side is no room.",
		pad: "Added to the margin.",
	},
	{
		tag: "<text>",
		margin:
			"Room around the drawn text. Always in a stored font. In the printer's own a and b wherever the line is drawn as a picture: inside a block, inside a <text> in a stored font, or on a line that also holds a block, a checkbox, an image beside text or more than one image. On a line the printer prints as characters, room is refused.",
		pad: "Added to the margin.",
	},
	{
		tag: "<check>, <list style=check>, <item>",
		margin: "Room around the checkbox. An item's own sides beat its list's, side by side.",
		pad: "Added to the margin.",
	},
];

/**
 * The markup reference.
 *
 * A language rather than an API: what goes inside one field of one endpoint's body. So there is no
 * address here and no key, a receipt template is written by someone who may never make the call
 * that prints it, and the material they need is the tag table and what each tag costs the paper.
 */
export default async function MarkupDocsPage() {
	// Outside any try: both an absent session and a refusal signal by throwing.
	await requirePagePermission("docs:read", "/docs/markup");

	const assetCap = await maxAssetBytes();
	const remoteTimeoutMs = await remoteFetchTimeoutMs();
	const remoteLimit = await maxRemoteReferences();
	const allowPlainHttp = await booleanSetting("images.allowPlainHttp");
	const allowedHosts = await stringSetting("images.allowedRemoteHosts");
	const acceptedFormats = await enumSetting<"png+jpeg" | "png">("assets.acceptedFormats");
	const variablesEnabled = await booleanSetting("variables.enabled");
	const maxVariableRefs = await integerSetting("variables.maxPerElement");
	const maxLineChars = await integerSetting("limits.maxLineChars");
	const maxTotalChars = await integerSetting("limits.maxTotalChars");
	const maxBlockDepth = await integerSetting("limits.maxBlockDepth");
	const maxTableCells = await integerSetting("limits.maxTableCells");
	const maxSeriesPoints = await integerSetting("limits.maxSeriesPoints");
	const maxRasterMb = await integerSetting("limits.maxRasterMb");
	const maxFontHeight = await integerSetting("limits.maxFontHeight");
	const maxFontUploadMb = await integerSetting("assets.maxFontUploadMb");

	return (
		<div className="flex w-full flex-col gap-5">
			<div className="grid gap-6 xl:grid-cols-[minmax(0,1fr)_210px] xl:items-start">
				<div className="flex min-w-0 flex-col gap-3">
					<DocSection {...SECTIONS[0]}>
						<Split>
							<Col>
								<P>
									Each line of <Mono>data</Mono> is one printed line before wrapping. Tags are case-insensitive, nest,
									and may open on one line and close on a later one, except <Mono>align</Mono>, <Mono>wrap</Mono>,{" "}
									<Mono>nowrap</Mono> and <Mono>hr</Mono>, which own whole lines: they open at the start of a line and
									close at the end of one. So do the block tags, which additionally admit no tags inside them, see
									Blocks below.
								</P>

								<P>
									<Mono>&lt;fill&gt;</Mono> is the exception that proves it. Alignment justifies a whole line, so a
									label on the left and an amount on the right cannot be two alignments, <Mono>&lt;fill&gt;</Mono> pads
									the gap between them instead, to whatever the device's width leaves over. It owns nothing, and may
									appear anywhere on a line and as often as you like.
								</P>

								<P>
									Control characters are refused. Markup is the only way to reach printer state, which is what stops a
									request desynchronising the device, a raw <Mono>ESC</Mono> in your text is an error, not a command.
								</P>

								<P>
									Every refusal is like that one: it comes back as a code, with the <Mono>line</Mono> of{" "}
									<Mono>data</Mono> that caused it and, where the problem is one character, the column, so a template
									that will not print says which line to look at rather than that something was wrong somewhere. The
									codes this page names are listed with the rest, and the body they arrive in described, under{" "}
									<DocLink href="/docs/api#errors">Errors</DocLink>.
								</P>

								<P>
									Wrapping counts columns, not characters: under <Mono>&lt;size width=2&gt;</Mono> each character costs
									two, so the same text wraps at half the paper width.
								</P>

								<P>
									Every value a tag takes is an attribute, written after its name as <Mono>key=value</Mono> and
									separated by spaces: <Mono>{"<box width=50 border=double>"}</Mono>, <Mono>{"<align to=center>"}</Mono>
									. A value is quoted, <Mono>key="a value"</Mono>, only when it holds a space or a <Mono>&gt;</Mono> of
									its own, a chart's <Mono>title</Mono> being the usual reason; anything else may be written bare, and a
									value from a fixed set, <Mono>to=Center</Mono>, matches whatever its case. A text value written empty,{" "}
									<Mono>title=""</Mono>, is the same as leaving the attribute off. An attribute a tag does not declare
									is <ErrorRef code="unknown_attribute" />; one the tag cannot do without and was not given, set twice,
									or given a value outside what it accepts, is <ErrorRef code="invalid_attribute" />.
								</P>

								<P>
									Whitespace from the start of a line up to a tag is indentation and prints nothing, tabs included, so
									nested tags can be written the way the examples below are. A line that starts with text keeps every
									space it was given; to print an indented line that starts with a tag, put the spaces inside it:{" "}
									<Mono>{"<bold>  Total</bold>"}</Mono>. The newline beside a tag is laid out the same way: a tag opened
									at the end of its line, or closed at the start of one, has that newline dropped, so a tag written over
									several lines prints what the same tag written on one line prints. A blank line written between
									content still prints.
								</P>

								<P>
									At most {maxLineChars} characters on one line of <Mono>data</Mono>, measured on the line as written
									rather than on what it prints, past which is <ErrorRef code="line_too_long" />; and at most{" "}
									{maxTotalChars} characters across every counted line together, past which is{" "}
									<ErrorRef code="text_too_large" />. Both are counted before a tag is interpreted, so they bound the
									request rather than the receipt it compiles to. There is no cap on how many lines a receipt is written
									on: the same content written on half as many lines wraps back to the same paper, so what a receipt
									costs to print is bounded where the cost is — see <Mono>maxOutputLines</Mono> below.
								</P>

								<P>
									The printer draws its own text, in its own fonts, and the symbols and the whole-line image below in
									its own firmware. Anything it cannot — a block, an image sharing a line with text, a line under a
									configured <Mono>font</Mono> — this server draws into a picture instead and sends as dots rather than
									characters, which is what <DocLink href="/docs/api#preview">Previewing a receipt</DocLink> below
									reports back as <Mono>rasterBytes</Mono> and <Mono>rasterLines</Mono>. Layout, Charts and Fonts below
									are exactly the tags that put a line on that path. Every raster a job draws together is bounded by{" "}
									<Mono>limits.maxRasterMb</Mono>, {maxRasterMb} MiB on this install, past which is{" "}
									<ErrorRef code="raster_budget_exceeded" />; see <DocLink href="/docs/api#errors">Errors</DocLink> for
									why that one is worth watching on a slow link.
								</P>
							</Col>

							<div className="min-w-0 overflow-x-auto rounded-lg border border-border">
								<Table>
									<TableHeader>
										<TableRow>
											<TableHead className="w-[280px]">Tag</TableHead>
											<TableHead>Meaning</TableHead>
										</TableRow>
									</TableHeader>
									<TableBody>
										{TAGS.map((tag) => (
											<TableRow key={tag.syntax}>
												<TableCell className="font-mono text-[11.5px] whitespace-nowrap text-sky-300/90">
													{tag.syntax}
												</TableCell>
												<TableCell className="text-[12px] text-muted-foreground">{tag.meaning}</TableCell>
											</TableRow>
										))}
									</TableBody>
								</Table>
							</div>
						</Split>
					</DocSection>

					<DocSection {...SECTIONS[1]}>
						<Split>
							<Col>
								<P>
									<Mono>{"{name}"}</Mono> is replaced by a configured value when the receipt compiles. It follows the
									same slug shape a device or agent name uses, lowercase letters, digits, dashes and underscores, up to
									64 characters, starting with a letter or number, so <Mono>{"{phone}"}</Mono> prints whatever this
									install's <Mono>phone</Mono> variable currently holds. A name nothing defines is{" "}
									<ErrorRef code="unknown_variable" />: a typo in a receipt has to be a failure the caller sees, not{" "}
									<Mono>{"{phne}"}</Mono> printed literally on a customer's copy.
								</P>

								<P>
									Only a slug-shaped name is a reference. <Mono>{"Table {1 of 4}"}</Mono> prints exactly as written,
									because a space is not part of that shape, which is what keeps braces usable in ordinary receipt text
									without an escape. <Mono>&amp;lbrace;</Mono> is the escape for the remaining case: printing the
									literal characters <Mono>{"{phone}"}</Mono> on an install where <Mono>phone</Mono> really is defined.
								</P>

								<P>
									A value is always plain text. A tag written inside one, <Mono>{"<bold>"}</Mono> in a variable's value,
									say, prints as those visible characters and is never obeyed: the substituted text is inserted as a
									single span, not fed back through the parser. The same holds for another reference, a value holding{" "}
									<Mono>{"{other}"}</Mono> prints exactly those eight characters. There is no recursion anywhere in this
									feature, deliberately: a value read once and never re-scanned is what a variable's value being
									"returned as-is" in the code actually means, and it is what keeps one variable's printed text from
									depending on the order another was evaluated in.
								</P>

								<P>
									Resolution has three layers, narrowest first: a value the print job itself supplied, then this
									printer's own override, then the variable's install-wide definition. A variable defined on the panel
									is <strong>locked by default</strong>, a print request may only replace one whose "Overridable" toggle
									is on. Supplying a value for one that is not is <ErrorRef code="variable_not_overridable" />. Only the
									middle layer is per-printer, and only a <Mono>STATIC</Mono> variable may carry one: a date's pattern
									and a printer's own name mean the same thing on every printer, so only a literal value can differ by
									printer. The markup is the same whoever computed the value, <Mono>{"{return_by}"}</Mono> looks
									identical whether it came from a definition here or from the request, but a print request can also
									send a date's <em>pattern</em> rather than a finished date, and have this install render it in its own
									zone and locale. See <DocLink href="/docs/api#submitting">Submitting a job</DocLink>.
								</P>

								<P>
									A variable is one of three kinds. <Mono>STATIC</Mono> is a literal value, the only kind a printer may
									override. <Mono>DATETIME</Mono> formats the instant the job compiles at against a{" "}
									<Mono>date-fns</Mono> pattern, in this install's configured time zone and locale, with an optional
									offset: <Mono>MINUTES</Mono> and <Mono>HOURS</Mono> are elapsed real time and never consult a
									calendar, while <Mono>DAYS</Mono>, <Mono>WEEKS</Mono> and <Mono>MONTHS</Mono> are calendar arithmetic
									done in that same zone, which is what keeps a return-by date on the same wall-clock time across a
									daylight-saving change rather than sliding by an hour. <Mono>CONTEXT</Mono> reads a fact about the
									print itself: the printer's name, its paper width in columns or millimetres or its codepage, the
									agent's name, hostname, operating system or version, the name of the API key that submitted the job,
									or this install's own address. Any of them prints as nothing when the print does not know it, a
									receipt composed on the Tools tab was submitted by no key, and an agent that has never connected has
									reported no hostname, because an empty span is honest where an invented word like "unknown" would be
									indistinguishable from a value someone configured.
								</P>

								<Aside>
									<Mono>cccc</Mono> and <Mono>EEEE</Mono> both spell out a day's full name, and in English they agree ,
									both give <Mono>Wednesday</Mono>. They part company in languages that inflect a weekday depending on
									where it sits in a sentence: <Mono>cccc</Mono> asks for the standalone name, the one a calendar prints
									on its own, while <Mono>EEEE</Mono> asks for the form used inside a date phrase, which in those
									languages carries the sense of <em>on</em> that day rather than naming it. A receipt printing a bare
									day name almost always wants <Mono>cccc</Mono>; reach for <Mono>EEEE</Mono> only inside a sentence
									that reads correctly with that form. On an install left at an English locale the choice makes no
									visible difference, which is exactly why it is worth getting right before the locale changes.
								</Aside>

								<P>
									<Mono>variables.enabled</Mono>, on the Settings tab, is the switch, and it ships <strong>on</strong>,{" "}
									{variablesEnabled
										? "as it is on this install right now"
										: "though this install has since switched it off, so every brace below prints as plain text"}
									. Turning it on changes what existing markup means: a slug-shaped <Mono>{"{something}"}</Mono> that
									used to print exactly as written now resolves or fails, so a receipt written before this feature
									existed can start answering <ErrorRef code="unknown_variable" /> the day it is switched on. Switched
									off again, a brace is ordinary text and every receipt prints exactly as it always did.
								</P>

								<P>
									At most {maxVariableRefs} <Mono>{"{name}"}</Mono> references are allowed in one line, past which is{" "}
									<ErrorRef code="too_many_variable_references" />, a bound on where the expansion happens, rather than
									leaving the printed-lines limit to catch it afterwards.
								</P>

								<P>
									An agent's own console does not expand any of this. Variables are resolved here, on the server, before
									a line ever reaches the wire. The console parses markup with its own separate implementation, which
									has never been taught what <Mono>{"{name}"}</Mono> means. A brace typed there stays literal.
								</P>
							</Col>

							<Col>
								<div className="min-w-0 overflow-x-auto rounded-lg border border-border">
									<Table>
										<TableHeader>
											<TableRow>
												<TableHead className="w-[90px]">Kind</TableHead>
												<TableHead>Prints</TableHead>
											</TableRow>
										</TableHeader>
										<TableBody>
											<TableRow>
												<TableCell className="font-mono text-[11.5px] whitespace-nowrap text-sky-300/90">
													STATIC
												</TableCell>
												<TableCell className="text-[12px] text-muted-foreground">
													Its configured value, unchanged. The only kind a printer may override.
												</TableCell>
											</TableRow>
											<TableRow>
												<TableCell className="font-mono text-[11.5px] whitespace-nowrap text-sky-300/90">
													DATETIME
												</TableCell>
												<TableCell className="text-[12px] text-muted-foreground">
													Its pattern, formatted against the instant the job compiles at, shifted by its offset if it
													has one.
												</TableCell>
											</TableRow>
											<TableRow>
												<TableCell className="font-mono text-[11.5px] whitespace-nowrap text-sky-300/90">
													CONTEXT
												</TableCell>
												<TableCell className="text-[12px] text-muted-foreground">
													The printer's name, its agent's name, or the API key that submitted the job.
												</TableCell>
											</TableRow>
										</TableBody>
									</Table>
								</div>

								<div className="min-w-0 overflow-x-auto rounded-lg border border-border">
									<Table>
										<TableHeader>
											<TableRow>
												<TableHead className="w-[140px]">Pattern</TableHead>
												<TableHead>Prints as</TableHead>
											</TableRow>
										</TableHeader>
										<TableBody>
											{DATE_PATTERNS.map((pattern) => (
												<TableRow key={pattern.pattern}>
													<TableCell className="font-mono text-[11.5px] whitespace-nowrap text-sky-300/90">
														{pattern.pattern}
													</TableCell>
													<TableCell className="text-[12px] text-muted-foreground">{pattern.example}</TableCell>
												</TableRow>
											))}
										</TableBody>
									</Table>
								</div>
							</Col>
						</Split>
					</DocSection>

					<DocSection {...SECTIONS[2]}>
						<Split>
							<Col>
								<P>
									<Mono>&lt;qr&gt;</Mono>, <Mono>&lt;barcode&gt;</Mono> and <Mono>&lt;pdf417&gt;</Mono> enclose the
									payload of a symbology, a URL, an article number, rather than text. No tag may appear inside one,
									since styling data changes nothing about the printed symbol, and nothing else may share the line: a
									symbol is a block of dots several lines tall, so anything beside it would overflow the line by
									construction. <Mono>&lt;align&gt;</Mono> still applies, because it justifies the whole line and the
									symbol with it.
								</P>

								<P>
									<Mono>&lt;image&gt;</Mono> is the fourth block, and it names its picture rather than carrying it:
									between the tags goes either the name of an image stored on the Assets tab or an <Mono>http(s)</Mono>{" "}
									URL. No tag may appear inside it either, but unlike a symbol it may share its line: text beside a
									picture is a line this server draws and sends as dots rather than one the printer sets in columns.{" "}
									<Mono>&lt;image width=50&gt;</Mono> prints at half the paper's printable width. The width is a
									percentage, 1–100, defaulting to 100, rather than a number of dots, because one install can have both
									80mm and 58mm printers behind a single agent and a dot count that fits one overruns the other.
								</P>

								<P>
									A stored image is the default and a URL is the escape hatch. Stored images are dithered here, once per
									paper width, and reach the agent with its device configuration, so a receipt printing one at the
									paper's full width carries only its name, however many times it repeats. Any other width has to be
									dithered for that width and carried inside the job, exactly as a URL's dots always are, and a receipt
									whose images come to more than one job can hold is refused with <ErrorRef code="image_too_large" />.
								</P>

								<P>
									What an agent holds is bounded: at most {IMAGE_LIMITS.maxSyncedRasters} rasters, one per stored image
									per distinct paper width behind that agent, taken in name order, and fewer than that when one does not
									fit the configuration frame or is too tall for the protocol to carry, which a handful of large images
									reach long before the count does. An image the agent does not hold, for any of those reasons or
									because it was stored while a job was already in flight, still prints at any width whose dots the job
									carries. At the paper's full width, the one case whose dots do not travel, it fails at the printer
									rather than in the response.
								</P>

								<P>
									A URL is fetched while the job compiles, which is the cost of naming a live image: an unreachable host
									fails the print with <ErrorRef code="invalid_tag_argument" /> instead of printing a receipt with a
									hole in it, and a slow one holds the request up. The fetch is guarded, {schemeClause(allowPlainHttp)},{" "}
									{seconds(remoteTimeoutMs)} for the whole of it including redirects,{" "}
									{describeBytes(MAX_REMOTE_IMAGE_BYTES)} of body, and the hostname must resolve to a public address
									{allowedHostsClause(allowedHosts)}, so a receipt cannot use this server to read something inside your
									network. {remoteLimitLead(remoteLimit)} <ErrorRef code="too_many_remote_images" />
									{remoteLimitTrail(remoteLimit)}
								</P>

								<P>
									Images are added on the Assets tab, by upload or by importing a URL once, and markup refers to one by
									its slug: the example beside names an image called <Mono>logo</Mono>, and a name that is not stored on
									this install is <ErrorRef code="unknown_asset" />. Whichever door a picture comes through, it must be{" "}
									{acceptedImageFormatsClause(acceptedFormats)} of at most {describeBytes(assetCap)} and{" "}
									{MAX_IMAGE_DIMENSION} pixels on each side, and a PNG must not be interlaced.
								</P>

								<P>
									One name is not an asset at all. <Mono>fenpos</Mono> is the application&apos;s own logo, which ships
									with the software rather than being stored here, so it cannot be uploaded under that name, and it
									cannot be deleted out from under the device test page. It is bundled at{" "}
									{BUNDLED_LOGO_WIDTHS.join(", ")} dots, which is the full width of a 32, 42 or 48 column printer;
									asking for it at any other width is <ErrorRef code="unbundled_logo_width" />, because the logo is
									never rescaled.
								</P>

								<P>
									<Mono>&lt;drawer&gt;</Mono> is the exception. It pulses a solenoid rather than laying down dots, so it
									costs the paper nothing and may sit beside text, the line that prints the total can open the till.
								</P>

								<P>
									Content is checked when the block closes, and refused with <ErrorRef code="invalid_tag_argument" /> at
									the opening tag. The rules beside are format only: a check digit that does not add up is refused as
									well, by the encoder rather than by the rule, so both mistakes come back in the response rather than
									on the paper.
								</P>

								<P>
									QR and PDF417 content must be ASCII, which is a limit of the agent rather than of the symbologies. Its
									printer library declares the symbol's length in characters while writing the string as UTF-8 bytes, so
									one character above <Mono>U+007F</Mono> leaves the printer reading a truncated payload as a perfectly
									valid symbol. A symbol that scans and is wrong is worse than one that fails to print, so it is refused
									here instead.
								</P>

								<P>
									<Mono>CODE128</Mono> takes its content literally. Code 128 has no field for which of its three code
									sets is in use, so the selector travels inside the data as <Mono>{"{A"}</Mono>, <Mono>{"{B"}</Mono> or{" "}
									<Mono>{"{C"}</Mono>; the agent names code set B itself and doubles every brace it was given. A brace
									prints as a brace, and there is no way to switch code set or emit an FNC character. Code set B is an
									ASCII range and nothing wider, so non-ASCII content is refused here rather than by the agent after the
									job has been accepted.
								</P>

								<Aside>
									<Mono>maxOutputLines</Mono> counts paper, not lines of <Mono>data</Mono>. A symbol costs the height it
									really prints , seven lines for a default-size QR code of a short URL, four for any linear barcode,
									and an image costs the lines its dots cover, rounded up to a whole one, which at the paper's full
									width is the picture's own proportions applied to the paper: a square logo on 32-column paper is 384
									dots each way, or sixteen lines. So a receipt of blocks spends the limit far faster than a receipt of
									text, and can come back <ErrorRef code="too_many_output_lines" />. A <Mono>&lt;hr&gt;</Mono> costs the
									one line it prints; <Mono>&lt;cut&gt;</Mono>, <Mono>&lt;feed&gt;</Mono> and{" "}
									<Mono>&lt;drawer&gt;</Mono> cost nothing, since none of them lays dots on the paper as text. The Tools
									tab shows what a job would spend against the limit before it is sent.
								</Aside>
							</Col>

							<Col>
								<div className="min-w-0 overflow-x-auto rounded-lg border border-border">
									<Table>
										<TableHeader>
											<TableRow>
												<TableHead className="w-[110px]">Symbology</TableHead>
												<TableHead>Content</TableHead>
											</TableRow>
										</TableHeader>
										<TableBody>
											{BarcodeSystem.values.map((system) => (
												<TableRow key={system}>
													<TableCell className="font-mono text-[11.5px] whitespace-nowrap text-sky-300/90">
														{system}
													</TableCell>
													<TableCell className="text-[12px] text-muted-foreground">
														{SYMBOLOGY_CONTENT[system]}
													</TableCell>
												</TableRow>
											))}
										</TableBody>
									</Table>
								</div>

								<CodeBlock label="data">{`<box>
  <align to=center><image>logo</image> <size width=2 height=2><bold>THE CORNER CAFE</bold></size></align>
</box>
<chart type=bar height=6 title="Cups by hour">
  <series>3,5,2,6</series>
  <labels>08,09,10,11</labels>
</chart>
<list style=number>
  <item>Flat white</item>
  <item>Croissant, warmed</item>
</list>
<align to=center><qr>https://natroutter.fi</qr></align>
<bold>Total<fill>5.50</bold>
<cut>`}</CodeBlock>
							</Col>
						</Split>
					</DocSection>

					<DocSection {...SECTIONS[3]}>
						<Split>
							<Col>
								<P>
									<Mono>&lt;box&gt;</Mono>, <Mono>&lt;table&gt;</Mono>, <Mono>&lt;row&gt;</Mono> and{" "}
									<Mono>&lt;cell&gt;</Mono> lay out a region of the paper rather than a run of text on it: each is drawn
									in dots by this server, so the printer never sees the columns and rows inside one, only the picture
									they become. <Mono>&lt;box&gt;</Mono> frames the lines it encloses; <Mono>&lt;table&gt;</Mono> is a
									grid of <Mono>&lt;row&gt;</Mono>s, each holding <Mono>&lt;cell&gt;</Mono>s and nothing else, with one
									rule between every pair of them and a thicker one every <Mono>group</Mono> rows or columns, which is
									what draws a sudoku grid's boxes rather than its cells.
								</P>

								<P>
									<Mono>&lt;box&gt;</Mono>, <Mono>&lt;table&gt;</Mono> and <Mono>&lt;chart&gt;</Mono>, below, must
									enclose whole lines, exactly like <Mono>&lt;align&gt;</Mono>: nothing may precede one on the line it
									opens and nothing may follow it on the line it closes. <Mono>&lt;row&gt;</Mono> and{" "}
									<Mono>&lt;cell&gt;</Mono> are free either way, and blocks nest inside one another — a table in a box
									in a table's cell — the same way styling tags do.
								</P>

								<P>
									<strong className="font-medium text-foreground">
										Write one tag to a line, indented a step per level
									</strong>
									, the way every example here is. A row of cells run together reads well enough at two cells and stops
									reading at five, and a line has {maxLineChars} characters to spend before{" "}
									<ErrorRef code="line_too_long" /> — which a wide row reaches long before the grid it draws is
									finished. Nothing in the markup requires it: the indentation prints nothing and the line breaks
									between cells are whitespace inside a row, so a grid written either way draws the same paper.
								</P>

								<P>
									A line holding only block tags — the line <Mono>&lt;table&gt;</Mono> opens on, or the one{" "}
									<Mono>&lt;/box&gt;</Mono> closes — prints nothing of its own: the region is drawn as one picture and
									the whitespace written around its tags is markup, not paper, the same courtesy indenting the source is
									always given.
								</P>

								<P>
									Blocks nest at most {maxBlockDepth} deep, an install-wide <Mono>limits.maxBlockDepth</Mono>, past
									which is <ErrorRef code="nesting_too_deep" />; one table's rows times its columns come to at most{" "}
									{maxTableCells} cells, <Mono>limits.maxTableCells</Mono>, past which is{" "}
									<ErrorRef code="too_many_cells" />. Both are measured on the document, not on what it draws, so a
									receipt is refused for its shape before this server spends any paper rendering it.
								</P>
							</Col>

							<Col>
								<div className="min-w-0 overflow-x-auto rounded-lg border border-border">
									<Table>
										<TableHeader>
											<TableRow>
												<TableHead className="w-[130px]">Attribute</TableHead>
												<TableHead className="w-[150px]">Values</TableHead>
												<TableHead>Default</TableHead>
											</TableRow>
										</TableHeader>
										<TableBody>
											{LAYOUT_ATTRIBUTES.map((row) => (
												<TableRow key={`${row.tag}.${row.attribute}`}>
													<TableCell className="font-mono text-[11.5px] whitespace-nowrap text-sky-300/90">
														{row.tag}.{row.attribute}
													</TableCell>
													<TableCell className="text-[12px] text-muted-foreground">{row.values}</TableCell>
													<TableCell className="text-[12px] text-muted-foreground">{row.fallback}</TableCell>
												</TableRow>
											))}
										</TableBody>
									</Table>
								</div>

								<CodeBlock label="sudoku corner">{`<table group=2>
  <row>
    <cell align=center>5</cell>
    <cell align=center>3</cell>
    <cell align=center>4</cell>
    <cell align=center>6</cell>
  </row>
  <row>
    <cell align=center>6</cell>
    <cell align=center>7</cell>
    <cell align=center>2</cell>
    <cell align=center>1</cell>
  </row>
  <row>
    <cell align=center>9</cell>
    <cell align=center>8</cell>
    <cell align=center>1</cell>
    <cell align=center>4</cell>
  </row>
  <row>
    <cell align=center>2</cell>
    <cell align=center>6</cell>
    <cell align=center>3</cell>
    <cell align=center>5</cell>
  </row>
</table>`}</CodeBlock>

								<CodeBlock label="forecast">{`<table>
  <row>
    <cell align=center><bold>Mon</bold></cell>
    <cell align=center><bold>Tue</bold></cell>
    <cell align=center shade=light><bold>Wed</bold></cell>
  </row>
  <row>
    <cell align=center>72°F</cell>
    <cell align=center>68°F</cell>
    <cell align=center shade=light>75°F</cell>
  </row>
</table>`}</CodeBlock>
							</Col>
						</Split>
					</DocSection>

					<DocSection {...SECTIONS[4]}>
						<Split>
							<Col>
								<P>
									<Mono>&lt;chart type=bar&gt;</Mono>, <Mono>&lt;chart type=line&gt;</Mono>,{" "}
									<Mono>&lt;chart type=pie&gt;</Mono> and <Mono>&lt;chart type=scatter&gt;</Mono> draw the{" "}
									<Mono>&lt;series&gt;</Mono> and <Mono>&lt;labels&gt;</Mono> it encloses as a plotted picture, sized by{" "}
									<Mono>width</Mono> and <Mono>height</Mono> (printed lines, 3–60, eight by default) and captioned by{" "}
									<Mono>title</Mono>.
								</P>

								<P>
									A <Mono>&lt;series&gt;</Mono> writes its values as a comma- or line-separated list,{" "}
									<Mono>3,5,2,6</Mono>, except on a scatter, whose points carry their own position: <Mono>x:y</Mono>{" "}
									pairs, <Mono>1:20,2:25,3:19</Mono>. <Mono>&lt;series name=Sales&gt;</Mono> names it, for the legend.{" "}
									<Mono>&lt;labels&gt;</Mono> names the categories the same way, one per plotted point; a scatter's own
									axis already carries numbers, so it draws no categories and a <Mono>&lt;labels&gt;</Mono> written on
									one is refused rather than silently dropped.
								</P>

								<P>
									A series that asks for none of its own is given a <Mono>pattern</Mono> — solid, hatch, dot or hollow —
									and, on a line or a scatter only, a <Mono>marker</Mono> — circle, square, triangle or cross — in turn,
									so that several series on one chart are still told apart without an author naming every fill by hand.{" "}
									<Mono>marker=none</Mono> asks for no mark at all. Asking a bar or a pie for a marker is refused:
									neither plots a point a mark could sit on.
								</P>

								<P>
									<Mono>legend</Mono> is <Mono>auto</Mono> by default, which shows one exactly when there is more than
									one series or the chart is a pie, since a pie's slices have no axis to read them off. <Mono>on</Mono>{" "}
									always draws it and <Mono>off</Mono> never does, even for a pie left to name its own slices some other
									way.
								</P>

								<P>
									A series may hold at most {maxSeriesPoints} values, an install-wide{" "}
									<Mono>limits.maxSeriesPoints</Mono>, past which is <ErrorRef code="too_many_points" />.
								</P>
							</Col>

							<Col>
								<CodeBlock label="temperature">{`<chart type=line height=8 title="Temperature this week" legend=on>
  <series name=High marker=circle>72,75,71,68,74,77,73</series>
  <series name=Low marker=square>58,60,57,55,59,61,58</series>
  <labels>Mon,Tue,Wed,Thu,Fri,Sat,Sun</labels>
</chart>`}</CodeBlock>
							</Col>
						</Split>
					</DocSection>

					<DocSection {...SECTIONS[5]}>
						<Split>
							<Col>
								<P>
									<Mono>&lt;text font=a&gt;</Mono> and <Mono>&lt;text font=b&gt;</Mono> select the printer's own two
									built-in faces, drawn in its own firmware at no paper cost beyond their glyphs; <Mono>size</Mono>{" "}
									means nothing on either and is refused as <ErrorRef code="invalid_attribute" />.{" "}
									<Mono>&lt;text font=name size=N&gt;</Mono> instead names a font stored on the <Mono>Assets</Mono> tab,
									a TTF or OTF file whose kind is read from its own bytes rather than declared, and draws it{" "}
									<Mono>size</Mono> dots tall, from 8 to {maxFontHeight}, this install's{" "}
									<Mono>limits.maxFontHeight</Mono>, 24 by default. A name storing no such font is{" "}
									<ErrorRef code="unknown_font" />, and an upload this server cannot parse as a font is{" "}
									<ErrorRef code="invalid_font" />.
								</P>

								<P>
									The printer has no command to select a face you uploaded, so a line that asks for one is drawn here
									and sent as a picture, exactly as <Mono>&lt;box&gt;</Mono> or <Mono>&lt;chart&gt;</Mono> are: naming a{" "}
									<Mono>font</Mono> is enough on its own to put an otherwise ordinary line of text on that path, whether
									or not anything beside it needs drawing.
								</P>

								<P>
									A character the chosen face has no glyph for is still governed by the device's{" "}
									<Mono>onUnsupported</Mono> policy, the drawn line does not exempt it: <Mono>REJECT</Mono> fails the
									print, <Mono>STRIP</Mono> drops the character, and <Mono>REPLACE</Mono> substitutes a glyph from the
									same face. Only how the character reaches the paper changes; what decides its fate does not.
								</P>

								<P>
									An upload is bounded by <Mono>assets.maxFontUploadMb</Mono>, {maxFontUploadMb} MiB on this install,
									kept apart from the image upload limit because a font file is a different kind of asset stored the
									same way.
								</P>
							</Col>

							<Col>
								<CodeBlock label="custom font">{`<text font=receipt-mono size=32><bold>Thank you!</bold></text>`}</CodeBlock>
							</Col>
						</Split>
					</DocSection>

					<DocSection {...SECTIONS[6]}>
						<Split>
							<Col>
								<P>
									<Mono>margin</Mono> is room outside what an element inks and <Mono>pad</Mono> is room inside its
									border, the way CSS has them. Both are counted in dots: 30 dots is one printed line and 12 dots is one
									column. <Mono>margin</Mono> takes -240 to 240 and <Mono>pad</Mono> takes 0 to 240. Leaving either off
									adds no room, except that a <Mono>&lt;box&gt;</Mono> and a <Mono>&lt;table&gt;</Mono>&apos;s cells
									keep 6 dots of pad a side. They go on every tag this server draws as dots and on the blocks the
									printer draws itself, listed beside this.
								</P>

								<P>
									Each has a shorthand and four sides. <Mono>margin=12</Mono> sets every side. <Mono>margin=12,24</Mono>{" "}
									sets the top and bottom, then the left and right. Three values set the top, the left and right, then
									the bottom, and four go round from the top: top, right, bottom, left. The values are separated by
									commas, and a space after a comma needs the value quoted, as in <Mono>margin=&quot;12, 24&quot;</Mono>
									. <Mono>margin-top</Mono>, <Mono>margin-right</Mono>, <Mono>margin-bottom</Mono> and{" "}
									<Mono>margin-left</Mono> set one side, and beat the shorthand on the same tag whichever is written
									first. <Mono>pad</Mono> and <Mono>pad-top</Mono> to <Mono>pad-left</Mono> work the same way.
								</P>

								<P>
									Only <Mono>&lt;box&gt;</Mono> and <Mono>&lt;table&gt;</Mono> draw a border with an inside to pad. A
									box pads inside its own border and a table inside every one of its cells, 6 dots a side when{" "}
									<Mono>pad</Mono> is left off. A <Mono>&lt;cell&gt;</Mono> can set its own <Mono>pad</Mono>, which
									replaces the table's on each side it sets and leaves the others alone. On every other tag{" "}
									<Mono>pad</Mono> is room outside the ink as well, added to the margin, so <Mono>margin=6 pad=6</Mono>{" "}
									on a QR code is 12 dots a side.
								</P>

								<P>
									A negative margin takes blank paper away rather than adding room, and never more than the element has:
									an image loses blank rows and columns off its edges but never a dot of ink, and a drawn line loses
									blank rows above and below what it prints. The printer draws a QR code, a barcode and a PDF417 itself,
									so they have no blank edge this server could take, and a negative side on one is no room. A block is
									laid out to the width it is offered, so a negative side on one has nothing to take either.
								</P>

								<P>
									<strong className="font-medium text-foreground">A shared line takes the largest.</strong> A line drawn
									as one picture has one top and one bottom, so when several elements on it ask for room above or below,
									the line gets the largest asked for on each side rather than the sum. Room to the left or right of an
									element in a line of text is a gap beside it in that line. Inside a block, the room above and below
									what it holds is drawn into the block.
								</P>

								<P>
									<strong className="font-medium text-foreground">Text over several lines is one block.</strong> A{" "}
									<Mono>&lt;text&gt;</Mono> that spans lines takes its room the way a CSS block does: the top above its
									first line, the bottom below its last, and the left and right beside every line it covers. A row the
									server wraps a long line onto is not one of those lines, and starts without the left room.
								</P>

								<P>
									Room to the left and right of a block narrows it, and its alignment and its <Mono>width</Mono> apply
									inside what is left. A QR code, a barcode, a PDF417 and an image on a line of their own are narrowed
									by the printer itself, which sets its print area in from each side while the block prints and back
									again after. Room beside a block or an image that leaves it none of the paper, or none of the block it
									sits in, is refused with <ErrorRef code="invalid_attribute" />, as a symbol too wide for what its room
									leaves is refused with <ErrorRef code="symbol_too_wide" />. The same goes for a written{" "}
									<Mono>pad</Mono> inside: a box whose border and pad take all of its width, or a table whose pad takes
									all of its narrowest column, or a cell whose pad takes all of its column, is refused with{" "}
									<ErrorRef code="invalid_attribute" />. The half cell a box or a cell pads by when no <Mono>pad</Mono>{" "}
									is written is never refused.
								</P>

								<P>
									An agent&apos;s own console takes the same room around a QR code, a barcode and a PDF417, and refuses
									room beside one that leaves none of the paper. It cannot measure a symbol, so a print area narrowed
									below the symbol&apos;s own width is left to the printer, which may skip the symbol. Console images
									take top and bottom room only: the console holds an image at the share of the whole paper it was
									synced for, so it leaves the room beside one out rather than narrow the print area around it. The room
									beside one is still checked against the paper.
								</P>

								<P>
									Room above and below is paper, and <Mono>maxOutputLines</Mono> counts it: a block costs the room
									before it, its own height and the room after it together, rounded up to whole lines. An image or a
									barcode on a line of its own whose bottom is left alone is fed on to the next whole line, as it always
									was. Setting the bottom replaces that, even to 0.
								</P>

								<Aside>
									<Mono>&lt;box pad&gt;</Mono> used to count units of six dots, 0 to 8. It now counts dots, so a box
									written with the old <Mono>pad=N</Mono> gets N dots where it had N times six: <Mono>pad=6</Mono>{" "}
									prints what <Mono>pad=1</Mono> did, and a box with no <Mono>pad</Mono> keeps its six dots a side.
									Multiply an old value by six to keep the same box.
								</Aside>

								<Aside>
									The Tools tab's paper preview draws the room above and beside each block at the paper&apos;s own
									scale. Its <Mono>Show feed lines</Mono> switch draws each blank line a <Mono>&lt;feed&gt;</Mono>{" "}
									leaves, every one carrying the marker, so the sheet is as long as the paper will be. The switch is
									remembered by this browser.
								</Aside>
							</Col>

							<Col>
								<div className="min-w-0 overflow-x-auto rounded-lg border border-border">
									<Table>
										<TableHeader>
											<TableRow>
												<TableHead className="w-[150px]">Tag</TableHead>
												<TableHead>margin</TableHead>
												<TableHead>pad</TableHead>
											</TableRow>
										</TableHeader>
										<TableBody>
											{SPACING_TAGS.map((row) => (
												<TableRow key={row.tag}>
													<TableCell className="font-mono text-[11.5px] text-sky-300/90">{row.tag}</TableCell>
													<TableCell className="text-[12px] text-muted-foreground">{row.margin}</TableCell>
													<TableCell className="text-[12px] text-muted-foreground">{row.pad}</TableCell>
												</TableRow>
											))}
										</TableBody>
									</Table>
								</div>

								<CodeBlock label="room around blocks">{`<box pad=12 margin=0,24>
  <align to=center><bold>THE CORNER CAFE</bold></align>
</box>
<image margin=-240,0>logo</image>
<align to=center><qr margin=15,0>https://natroutter.fi</qr></align>
<barcode type=CODE128 margin-top=30 margin-bottom=0>ORDER-1234</barcode>
<feed lines=3>
<cut>`}</CodeBlock>

								<P>
									The box holds its title 12 dots in from its border on every side, and stands 24 dots in from each edge
									of the paper. The logo loses whatever blank rows it has above and below, and none of its ink. The QR
									code has half a line above and below it, so it costs one line more than it would without. The barcode
									has a whole line above it and nothing after it, where it would have been fed on to the next line. The
									feed leaves three blank lines above the cut.
								</P>
							</Col>
						</Split>
					</DocSection>
				</div>

				<ContentsRail sections={SECTIONS} />
			</div>
		</div>
	);
}
