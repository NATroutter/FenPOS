import type { Attributes } from "@/lib/markup/attributes";
import { MARGIN, PAD, SIDES, type Side, type SpacingAttribute, sideAttribute } from "@/lib/markup/tags";

/**
 * Room on each side of an element, in dots, or null for a side nothing was written for.
 *
 * Null rather than zero because a side left alone keeps its default, and the default is not always
 * nothing: a raster's bottom edge is fed on to the next whole line unless the bottom is set.
 */
export type Sides = Record<Side, number | null>;

/** No side set. */
export const UNSET: Sides = { top: null, right: null, bottom: null, left: null };

/**
 * The sides one of `margin` and `pad` sets on a tag: the shorthand first, then each side written on
 * its own over it, whatever order the two were written in.
 *
 * @param attributes the tag's attributes, already checked against its table
 * @param spacing which of the two to read
 */
export function readSides(attributes: Attributes, spacing: SpacingAttribute): Sides {
	const shorthand = attributes[spacing.name];
	const all = typeof shorthand === "string" ? shorthand.split(",").map(Number) : null;
	const sides = { ...UNSET };
	for (const [index, side] of SIDES.entries()) {
		const own = attributes[sideAttribute(spacing, side)];
		sides[side] = typeof own === "number" ? own : (all?.[index] ?? null);
	}
	return sides;
}

/**
 * The room outside an element: its margin, plus its pad where it has no border to pad inside of.
 *
 * @param attributes the tag's attributes, already checked against its table
 * @param padsInside whether the element draws a border that its pad sits inside
 * @returns the sides, or undefined when nothing was written at all
 */
export function outsideSpacing(attributes: Attributes, padsInside: boolean): Sides | undefined {
	const margin = readSides(attributes, MARGIN);
	const pad = padsInside ? UNSET : readSides(attributes, PAD);
	const sides = { ...UNSET };
	let any = false;
	for (const side of SIDES) {
		if (margin[side] !== null || pad[side] !== null) {
			sides[side] = (margin[side] ?? 0) + (pad[side] ?? 0);
			any = true;
		}
	}
	return any ? sides : undefined;
}

/**
 * The room several elements on one line share: the largest set on each side.
 *
 * A line is one picture with one top and one bottom, so two elements that each asked for room
 * above it get the larger of the two rather than both, the way two neighbouring CSS margins
 * collapse into the larger.
 */
export function largest(all: readonly (Sides | undefined)[]): Sides {
	const sides = { ...UNSET };
	for (const one of all) {
		if (!one) {
			continue;
		}
		for (const side of SIDES) {
			const value = one[side];
			if (value !== null) {
				sides[side] = Math.max(sides[side] ?? value, value);
			}
		}
	}
	return sides;
}

/**
 * The room one element set for itself, falling back side by side to what encloses it: how a list
 * entry's own room overrides the room its list gives every entry.
 */
export function overriding(own: Sides | undefined, fallback: Sides | undefined): Sides | undefined {
	if (!own) {
		return fallback;
	}
	if (!fallback) {
		return own;
	}
	const sides = { ...UNSET };
	for (const side of SIDES) {
		sides[side] = own[side] ?? fallback[side];
	}
	return sides;
}

/** A side's value where only room can be added, so a negative value or none is no room at all. */
export function added(value: number | null | undefined): number {
	return Math.max(0, value ?? 0);
}
