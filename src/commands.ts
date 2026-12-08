import { useEffect, useRef } from "react";

// Commands by name, for the command palette (Ctrl+Shift+P, or ">" in Go to anything). The app
// runs most itself; a view's own choices (the Log's view menu, a diff's viewer, the Files tab's
// boxes) are sent to whichever view holds them, which listens while it is shown.

const EVENT = "refrail:command";

/** Asks the shown view that owns `id` to run it. */
export function sendCommand(id: string) {
  window.dispatchEvent(new CustomEvent<string>(EVENT, { detail: id }));
}

/** Runs `handler` for each command sent while `on`; the latest handler, so it sees the view's state. */
export function useCommands(handler: (id: string) => void, on = true) {
  const latest = useRef(handler);
  latest.current = handler;
  useEffect(() => {
    if (!on) return;
    const listen = (e: Event) => latest.current((e as CustomEvent<string>).detail);
    window.addEventListener(EVENT, listen);
    return () => window.removeEventListener(EVENT, listen);
  }, [on]);
}

/** Whether a key went to a text box, where letters and `?` are typing. */
export function typing(target: EventTarget | null): boolean {
  return target instanceof HTMLElement && (target.tagName === "INPUT" || target.tagName === "TEXTAREA" || target.tagName === "SELECT" || target.isContentEditable);
}
