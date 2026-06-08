import { getCurrentWindow } from "@tauri-apps/api/window";
import { useSyncExternalStore } from "react";
import { isTauriRuntime } from "@/lib/api/tauri";

export type ViewportMode = "compact" | "balanced" | "wide";
export type ViewportOrientation = "portrait" | "landscape";

export interface ViewportProfile {
  width: number;
  height: number;
  aspectRatio: number;
  mode: ViewportMode;
  orientation: ViewportOrientation;
}

function readWindowProfile(): ViewportProfile {
  if (typeof window === "undefined") {
    return {
      width: 1440,
      height: 900,
      aspectRatio: 1.6,
      mode: "balanced",
      orientation: "landscape",
    };
  }

  const width = Math.max(1, Math.round(window.visualViewport?.width ?? window.innerWidth));
  const height = Math.max(1, Math.round(window.visualViewport?.height ?? window.innerHeight));
  const aspectRatio = width / Math.max(height, 1);
  const orientation = aspectRatio >= 1 ? "landscape" : "portrait";
  const ultraWide = aspectRatio >= 1.95;

  const mode: ViewportMode =
    width < 1280 || height < 760 || aspectRatio < 1.28
      ? "compact"
      : !ultraWide && width >= 1680 && height >= 880 && aspectRatio > 1.45
        ? "wide"
        : "balanced";

  return {
    width,
    height,
    aspectRatio,
    mode,
    orientation,
  };
}

let cachedProfile = readWindowProfile();
const subscribers = new Set<() => void>();
let listening = false;
let unlistenScaleChange: (() => void) | null = null;

function emitChange() {
  cachedProfile = readWindowProfile();
  subscribers.forEach((callback) => callback());
}

function subscribe(callback: () => void) {
  subscribers.add(callback);

  if (typeof window !== "undefined" && !listening) {
    listening = true;
    window.addEventListener("resize", emitChange);
    window.visualViewport?.addEventListener("resize", emitChange);
    window.visualViewport?.addEventListener("scroll", emitChange);

    if (isTauriRuntime()) {
      void getCurrentWindow()
        .onScaleChanged(() => {
          emitChange();
        })
        .then((unlisten) => {
          if (listening) {
            unlistenScaleChange = unlisten;
            return;
          }
          unlisten();
        })
        .catch(() => {
          unlistenScaleChange = null;
        });
    }
  }

  return () => {
    subscribers.delete(callback);
    if (subscribers.size === 0 && typeof window !== "undefined" && listening) {
      listening = false;
      window.removeEventListener("resize", emitChange);
      window.visualViewport?.removeEventListener("resize", emitChange);
      window.visualViewport?.removeEventListener("scroll", emitChange);
      unlistenScaleChange?.();
      unlistenScaleChange = null;
    }
  };
}

export function useViewportProfile() {
  return useSyncExternalStore(subscribe, () => cachedProfile, () => cachedProfile);
}
