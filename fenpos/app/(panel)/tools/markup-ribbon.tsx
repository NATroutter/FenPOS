"use client";

import {
	AlignCenter,
	AlignLeft,
	AlignRight,
	ArrowDownToLine,
	ArrowRightFromLine,
	Banknote,
	Barcode,
	Bold,
	Braces,
	ChartColumn,
	Contrast,
	Ellipsis,
	Gauge,
	ImageIcon,
	List,
	Minus,
	QrCode,
	ScanBarcode,
	Scissors,
	Square,
	SquareCheck,
	Table,
	Type,
	Underline,
	WrapText,
} from "lucide-react";
import { type ReactNode, useLayoutEffect, useRef, useState } from "react";

import { Button } from "@/components/ui/button";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";

import type { InsertTag } from "./insert-dialog";

/** One button on the ribbon: what it writes, and how it is described. */
interface RibbonAction {
	label: string;
	tag: string;
	attributes?: Record<string, string>;
	/** The markup it writes, or what it asks for, shown in the button's tooltip. */
	note: string;
	icon: ReactNode;
	/**
	 * Opens the insert dialog instead of writing the tag straight away, for a tag that is useless
	 * without something only the operator knows: which image, which symbology, what a code encodes.
	 */
	prompt?: InsertTag;
}

/** Buttons that belong together, under a name drawn beneath them. */
interface RibbonGroup {
	label: string;
	actions: RibbonAction[];
}

/** One tab of the ribbon: a family of tools, shown together when it is picked. */
interface RibbonTab {
	value: string;
	label: string;
	groups: RibbonGroup[];
}

/**
 * The size multipliers, drawn as what they multiply rather than as an icon.
 *
 * No icon says "twice as wide but not taller" as quickly as `2×1` does, and the four of them side by
 * side read as a scale.
 */
function Multiplier({ text }: { text: string }) {
	return <span className="font-mono text-[11px] font-semibold leading-none">{text}</span>;
}

const ICON = "size-4";

/**
 * Everything the toolbar can write, by tab.
 *
 * Text holds what is done to words, Layout where things sit on the paper, Insert the content that is
 * not plain text, Codes what a scanner reads, and Printer what the printer itself does. The split is
 * by what a person is trying to do at that moment, so the tab they need is the one whose name
 * describes it, and no tab holds more than a handful of buttons.
 */
export const RIBBON_TABS: RibbonTab[] = [
	{
		value: "text",
		label: "Text",
		groups: [
			{
				label: "Style",
				actions: [
					{ label: "Bold", tag: "bold", note: "<bold>", icon: <Bold className={ICON} /> },
					{ label: "Underline", tag: "underline", note: "<underline>", icon: <Underline className={ICON} /> },
					{ label: "Invert", tag: "invert", note: "<invert>", icon: <Contrast className={ICON} /> },
				],
			},
			{
				label: "Font",
				actions: [
					{
						label: "Font",
						tag: "text",
						prompt: "text",
						note: "a, b or a stored font",
						icon: <Type className={ICON} />,
					},
				],
			},
			{
				label: "Size",
				actions: [
					{
						label: "Wide",
						tag: "size",
						attributes: { width: "2" },
						note: "<size width=2>",
						icon: <Multiplier text="2×1" />,
					},
					{
						label: "Tall",
						tag: "size",
						attributes: { height: "2" },
						note: "<size height=2>",
						icon: <Multiplier text="1×2" />,
					},
					{
						label: "Double",
						tag: "size",
						attributes: { width: "2", height: "2" },
						note: "<size width=2 height=2>",
						icon: <Multiplier text="2×2" />,
					},
					{
						label: "Triple",
						tag: "size",
						attributes: { width: "3", height: "3" },
						note: "<size width=3 height=3>",
						icon: <Multiplier text="3×3" />,
					},
				],
			},
			{
				label: "Line",
				actions: [
					{
						label: "Wrap",
						tag: "wrap",
						note: "Break this line at the paper width",
						icon: <WrapText className={ICON} />,
					},
					{
						label: "No wrap",
						tag: "nowrap",
						note: "Print this line as written",
						icon: <ArrowRightFromLine className={ICON} />,
					},
				],
			},
		],
	},
	{
		value: "layout",
		label: "Layout",
		groups: [
			{
				label: "Align",
				actions: [
					{
						label: "Left",
						tag: "align",
						attributes: { to: "left" },
						note: "<align to=left>",
						icon: <AlignLeft className={ICON} />,
					},
					{
						label: "Centre",
						tag: "align",
						attributes: { to: "center" },
						note: "<align to=center>",
						icon: <AlignCenter className={ICON} />,
					},
					{
						label: "Right",
						tag: "align",
						attributes: { to: "right" },
						note: "<align to=right>",
						icon: <AlignRight className={ICON} />,
					},
				],
			},
			{
				label: "Frame",
				actions: [
					{
						label: "Box",
						tag: "box",
						prompt: "box",
						note: "Frame the selected lines",
						icon: <Square className={ICON} />,
					},
					{
						label: "Table",
						tag: "table",
						prompt: "table",
						note: "Rows, columns and their cells",
						icon: <Table className={ICON} />,
					},
				],
			},
			{
				label: "Lines",
				actions: [
					{ label: "Rule", tag: "hr", note: "A full-width line", icon: <Minus className={ICON} /> },
					{
						label: "Fill",
						tag: "fill",
						prompt: "fill",
						note: "Pads out to the paper's width",
						icon: <Ellipsis className={ICON} />,
					},
				],
			},
		],
	},
	{
		value: "insert",
		label: "Insert",
		groups: [
			{
				label: "Lists",
				actions: [
					{
						label: "List",
						tag: "list",
						prompt: "list",
						note: "Dashed, numbered, lettered or checked",
						icon: <List className={ICON} />,
					},
					{
						label: "Checkbox",
						tag: "check",
						prompt: "check",
						note: "A box to tick, beside its text",
						icon: <SquareCheck className={ICON} />,
					},
				],
			},
			{
				label: "Graphics",
				actions: [
					{
						label: "Image",
						tag: "image",
						prompt: "image",
						note: "Pick a stored image, or give a URL",
						icon: <ImageIcon className={ICON} />,
					},
					{
						label: "Chart",
						tag: "chart",
						prompt: "chart",
						note: "bar, line, pie or scatter",
						icon: <ChartColumn className={ICON} />,
					},
					{ label: "Gauge", tag: "bar", prompt: "bar", note: "0 to 100", icon: <Gauge className={ICON} /> },
				],
			},
			{
				label: "Data",
				actions: [
					{
						label: "Variable",
						tag: "variable",
						prompt: "variable",
						note: "Pick a value defined on the Variables tab",
						icon: <Braces className={ICON} />,
					},
				],
			},
		],
	},
	{
		value: "codes",
		label: "Codes",
		groups: [
			{
				label: "Codes",
				actions: [
					{
						label: "QR code",
						tag: "qr",
						prompt: "qr",
						note: "Choose what it encodes",
						icon: <QrCode className={ICON} />,
					},
					{
						label: "Barcode",
						tag: "barcode",
						prompt: "barcode",
						note: "Choose a symbology and content",
						icon: <Barcode className={ICON} />,
					},
					{
						label: "PDF417",
						tag: "pdf417",
						prompt: "pdf417",
						note: "Choose what it encodes",
						icon: <ScanBarcode className={ICON} />,
					},
				],
			},
		],
	},
	{
		value: "printer",
		label: "Printer",
		groups: [
			{
				label: "Paper",
				actions: [
					{
						label: "Feed",
						tag: "feed",
						prompt: "feed",
						note: "Advance the paper",
						icon: <ArrowDownToLine className={ICON} />,
					},
					{ label: "Cut", tag: "cut", note: "Cut the paper", icon: <Scissors className={ICON} /> },
				],
			},
			{
				label: "Hardware",
				actions: [
					{ label: "Cash drawer", tag: "drawer", note: "Pulse the drawer", icon: <Banknote className={ICON} /> },
				],
			},
		],
	},
];

/**
 * The markup editor's toolbar: tabs of labelled buttons, one tab per family of tags.
 *
 * Each button draws its icon above its name while the tab's buttons fit the pane on one row. When the
 * pane is dragged narrower than that, the tab switches to icon buttons that wrap, and keeps its group
 * names, so a narrow editor never scrolls its toolbar sideways or hides a button behind a menu. Every
 * button's tooltip names the markup it writes, so the toolbar teaches the language rather than hiding
 * it.
 *
 * @param onPick writes a tag that needs nothing more
 * @param onPrompt opens the insert dialog for a tag that needs an answer first
 * @param trailing what sits at the end of the tab row: the editor's own controls
 */
export function MarkupRibbon({
	onPick,
	onPrompt,
	trailing,
}: {
	onPick: (tag: string, attributes?: Record<string, string>) => void;
	onPrompt: (prompt: InsertTag) => void;
	trailing?: ReactNode;
}) {
	const [tab, setTab] = useState(RIBBON_TABS[0].value);
	const [compact, setCompact] = useState(false);
	const row = useRef<HTMLDivElement>(null);
	/** The width each tab's labelled row needed, measured the last time it did not fit. */
	const needed = useRef<Record<string, number>>({});

	// Measured rather than set by breakpoints, because what fits depends on the tab: Text holds twelve
	// buttons and Codes three. The labelled row never wraps, so its overflow is the measurement. Done
	// before paint, so a narrow pane never flashes the row that did not fit.
	useLayoutEffect(() => {
		const element = row.current;
		if (!element) {
			return;
		}
		const measure = (): void => {
			if (!compact) {
				if (element.scrollWidth > element.clientWidth + 1) {
					needed.current[tab] = element.scrollWidth;
					setCompact(true);
				}
				return;
			}
			const wanted = needed.current[tab];
			if (wanted !== undefined && element.clientWidth >= wanted) {
				setCompact(false);
			}
		};
		measure();
		const observer = new ResizeObserver(measure);
		observer.observe(element);
		return () => observer.disconnect();
	}, [tab, compact]);

	return (
		<Tabs
			value={tab}
			onValueChange={(next) => {
				setTab(String(next));
				// Every tab starts labelled and measures itself, since the last one's answer says
				// nothing about how wide this one is.
				setCompact(false);
			}}
			className="shrink-0 gap-0 border-b border-border"
		>
			<div className="flex flex-wrap items-center justify-between gap-x-3 gap-y-1 border-b border-border bg-card-band px-2">
				<TabsList variant="line" className="h-9">
					{RIBBON_TABS.map((entry) => (
						<TabsTrigger key={entry.value} value={entry.value} className="px-2.5 text-[12px]">
							{entry.label}
						</TabsTrigger>
					))}
				</TabsList>
				{trailing ? <div className="flex flex-wrap items-center gap-1.5 py-1">{trailing}</div> : null}
			</div>

			{RIBBON_TABS.map((entry) => (
				<TabsContent key={entry.value} value={entry.value} className="px-2 py-1.5">
					<div
						ref={entry.value === tab ? row : undefined}
						className={`flex ${compact ? "flex-wrap gap-y-1.5" : "flex-nowrap overflow-hidden"}`}
					>
						{entry.groups.map((group) => (
							<div
								key={group.label}
								className="flex shrink-0 flex-col items-center gap-1 border-border px-2 not-first:border-l"
							>
								<div className="flex gap-0.5">
									{group.actions.map((action) => (
										<RibbonButton
											key={action.label}
											action={action}
											compact={compact}
											onClick={() => (action.prompt ? onPrompt(action.prompt) : onPick(action.tag, action.attributes))}
										/>
									))}
								</div>
								<span className="text-[10px] uppercase tracking-wider text-subtle-foreground">{group.label}</span>
							</div>
						))}
					</div>
				</TabsContent>
			))}
		</Tabs>
	);
}

/**
 * One ribbon button, labelled or as an icon alone.
 *
 * `title` in both forms: the icon alone does not say what `<invert>` is, and the label alone does not
 * say what it writes.
 */
function RibbonButton({ action, compact, onClick }: { action: RibbonAction; compact: boolean; onClick: () => void }) {
	const title = `${action.label}: ${action.note}${action.prompt ? " (asks first)" : ""}`;
	if (compact) {
		return (
			<Button
				type="button"
				variant="ghost"
				size="sm"
				className="h-7 min-w-7 px-1.5"
				aria-label={action.label}
				title={title}
				onClick={onClick}
			>
				{action.icon}
			</Button>
		);
	}
	return (
		<Button
			type="button"
			variant="ghost"
			className="h-13 min-w-13 flex-col gap-1 px-1.5 text-[11px] font-normal"
			title={title}
			onClick={onClick}
		>
			{action.icon}
			{action.label}
		</Button>
	);
}
