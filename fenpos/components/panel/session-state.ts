"use client";

import { type Dispatch, type SetStateAction, useEffect, useState } from "react";

/**
 * A string state that survives leaving the page.
 *
 * The app router unmounts a page's components when you navigate away, so anything held in
 * `useState` is gone by the time you come back. On most tabs that is correct — a filter or a
 * dialog should not haunt you. On the Tools tab it is destructive: an operator composing a
 * receipt who opens Docs to check a tag returns to an empty editor and has to start again.
 *
 * Session storage rather than local storage, because the right lifetime is the sitting: what
 * you were drafting an hour ago in another window is not what you want back tomorrow.
 *
 * **The stored value is read after mount, never during render.** Reading it while rendering
 * would make the server's HTML and the browser's first paint disagree, which React reports as
 * a hydration error. The cost is one frame showing the initial value.
 *
 * @param key storage key, namespaced by the tool that owns it
 * @param initial the value before anything has been stored, and on a fresh session
 * @returns the current value and a setter, as `useState` does
 */
export function useSessionState(key: string, initial: string): [string, Dispatch<SetStateAction<string>>] {
	return useStoredState("session", key, initial);
}

/**
 * A string state that survives closing the browser, for a preference rather than a draft.
 *
 * Local storage rather than session storage, because a choice about how the tool looks is one the
 * operator made once and expects to find again tomorrow. Read after mount for the reason
 * {@link useSessionState} is.
 *
 * @param key storage key, namespaced by the tool that owns it
 * @param initial the value before anything has been stored
 * @returns the current value and a setter, as `useState` does
 */
export function useLocalState(key: string, initial: string): [string, Dispatch<SetStateAction<string>>] {
	return useStoredState("local", key, initial);
}

function useStoredState(
	lifetime: "session" | "local",
	key: string,
	initial: string,
): [string, Dispatch<SetStateAction<string>>] {
	const [value, setValue] = useState(initial);
	const [restored, setRestored] = useState(false);

	useEffect(() => {
		try {
			const stored = storage(lifetime).getItem(key);
			if (stored !== null) {
				setValue(stored);
			}
		} catch {
			// Storage is unavailable in some privacy modes. The tool still works. It simply
			// forgets, which is the behaviour it had before this hook existed.
		}
		setRestored(true);
	}, [lifetime, key]);

	useEffect(() => {
		// Not before the restore has run, or the initial value would overwrite what was stored.
		if (!restored) {
			return;
		}
		try {
			storage(lifetime).setItem(key, value);
		} catch {
			// Quota or privacy mode; nothing to do but keep working.
		}
	}, [lifetime, key, value, restored]);

	return [value, setValue];
}

function storage(lifetime: "session" | "local"): Storage {
	return lifetime === "session" ? window.sessionStorage : window.localStorage;
}
