import { getCurrentWindow } from "@tauri-apps/api/window";
import { type RefObject, useEffect, useRef } from "react";
import { writeLessonResumeCheckpoint } from "@/features/player/services/lesson-resume-cache";
import { computeCompleted } from "@/features/player/services/player-utils";
import { isTauriRuntime } from "@/lib/api/tauri";
import { atlasApi } from "@/lib/api/atlas-api";
import { useAppStore } from "@/store/app-store";

const REMOTE_SAVE_INTERVAL_MS = 4000;
const MIN_REMOTE_SAVE_DELTA_SECONDS = 3;
const WATCH_HISTORY_INTERVAL_MS = 45000;

type PersistReason =
  | "interval"
  | "pause"
  | "seeked"
  | "ended"
  | "ratechange"
  | "volumechange"
  | "visibilitychange"
  | "pagehide"
  | "beforeunload"
  | "blur"
  | "close-requested"
  | "cleanup";

interface SavedProgressSnapshot {
  currentTimeSeconds: number;
  progressPercent: number;
  completed: boolean;
  speed: number;
  volume: number;
  reason: PersistReason;
}

interface UseLessonAutosaveArgs {
  lessonId: number;
  videoRef: RefObject<HTMLVideoElement>;
  onSaved?: (snapshot: SavedProgressSnapshot) => void;
}

export function useLessonAutosave({ lessonId, videoRef, onSaved }: UseLessonAutosaveArgs) {
  const thresholdPercent = useAppStore((state) => state.settings?.completionThresholdPercent ?? 92);
  const onSavedRef = useRef(onSaved);
  const lastPersistedRef = useRef<{
    currentTimeSeconds: number;
    progressPercent: number;
    completed: boolean;
    speed: number;
    volume: number;
  } | null>(null);
  const lastPersistedAtRef = useRef(0);
  const lastWatchHistoryAtRef = useRef(0);
  const inFlightRef = useRef<Promise<void> | null>(null);
  const queuedPersistRef = useRef<{
    reason: PersistReason;
    force: boolean;
    captureWatchHistory: boolean;
  } | null>(null);
  const lastCheckpointSecondRef = useRef(-1);

  useEffect(() => {
    onSavedRef.current = onSaved;
  }, [onSaved]);

  useEffect(() => {
    const video = videoRef.current;
    if (!video || lessonId <= 0) {
      return;
    }

    const buildSnapshot = (): SavedProgressSnapshot => {
      const currentTime = Math.floor(video.currentTime);
      const duration = Number.isFinite(video.duration) ? video.duration : 0;
      const completed = computeCompleted(currentTime, duration, thresholdPercent);
      const progressPercent = duration > 0 ? Math.max(0, Math.min(100, Math.round((currentTime / duration) * 100))) : 0;

      return {
        currentTimeSeconds: currentTime,
        progressPercent,
        completed,
        speed: video.playbackRate,
        volume: video.volume,
        reason: "interval",
      };
    };

    const shouldSkipSnapshot = (snapshot: SavedProgressSnapshot, force: boolean) => {
      const lastPersisted = lastPersistedRef.current;
      if (!lastPersisted) {
        return false;
      }

      const samePlaybackSettings =
        Math.abs(lastPersisted.speed - snapshot.speed) < 0.01 &&
        Math.abs(lastPersisted.volume - snapshot.volume) < 0.01 &&
        lastPersisted.completed === snapshot.completed;
      const sameTimeline = Math.abs(lastPersisted.currentTimeSeconds - snapshot.currentTimeSeconds) < 1;

      if (force) {
        return samePlaybackSettings && sameTimeline;
      }

      return samePlaybackSettings && sameTimeline;
    };

    const shouldPersistRemotely = (snapshot: SavedProgressSnapshot, force: boolean) => {
      if (force || !lastPersistedRef.current) {
        return true;
      }

      const timelineDelta = Math.abs(snapshot.currentTimeSeconds - lastPersistedRef.current.currentTimeSeconds);
      const playbackChanged =
        Math.abs(snapshot.speed - lastPersistedRef.current.speed) >= 0.01 ||
        Math.abs(snapshot.volume - lastPersistedRef.current.volume) >= 0.01 ||
        snapshot.completed !== lastPersistedRef.current.completed;
      const staleRemoteState = Date.now() - lastPersistedAtRef.current >= REMOTE_SAVE_INTERVAL_MS * 2;

      return playbackChanged || timelineDelta >= MIN_REMOTE_SAVE_DELTA_SECONDS || staleRemoteState;
    };

    const checkpoint = (snapshot: SavedProgressSnapshot) => {
      writeLessonResumeCheckpoint({
        lessonId,
        currentTimeSeconds: snapshot.currentTimeSeconds,
        progressPercent: snapshot.progressPercent,
        completed: snapshot.completed,
        speed: snapshot.speed,
        volume: snapshot.volume,
        savedAt: new Date().toISOString(),
      });
      lastCheckpointSecondRef.current = snapshot.currentTimeSeconds;
    };

    const flushPersist = async (
      reason: PersistReason = "interval",
      force = false,
      captureWatchHistory = false,
    ) => {
      if (inFlightRef.current) {
        queuedPersistRef.current = {
          reason,
          force: queuedPersistRef.current?.force || force,
          captureWatchHistory: queuedPersistRef.current?.captureWatchHistory || captureWatchHistory,
        };
        return inFlightRef.current;
      }

      const task = (async () => {
        const snapshot = buildSnapshot();
        snapshot.reason = reason;
        checkpoint(snapshot);

        if (shouldSkipSnapshot(snapshot, force) || !shouldPersistRemotely(snapshot, force)) {
          return;
        }

        try {
          const shouldCaptureWatchHistory =
            captureWatchHistory && (force || Date.now() - lastWatchHistoryAtRef.current >= WATCH_HISTORY_INTERVAL_MS);

          await atlasApi.saveLessonProgress({
            lessonId,
            currentTimeSeconds: snapshot.currentTimeSeconds,
            speed: snapshot.speed,
            volume: snapshot.volume,
            completed: snapshot.completed,
            captureWatchHistory: shouldCaptureWatchHistory,
          });

          lastPersistedRef.current = {
            currentTimeSeconds: snapshot.currentTimeSeconds,
            progressPercent: snapshot.progressPercent,
            completed: snapshot.completed,
            speed: snapshot.speed,
            volume: snapshot.volume,
          };
          lastPersistedAtRef.current = Date.now();
          if (shouldCaptureWatchHistory) {
            lastWatchHistoryAtRef.current = lastPersistedAtRef.current;
          }
          onSavedRef.current?.(snapshot);
        } catch (error) {
          console.error("No se pudo guardar el progreso de la clase.", error);
        }
      })().finally(async () => {
        inFlightRef.current = null;
        const queued = queuedPersistRef.current;
        queuedPersistRef.current = null;
        if (queued) {
          await flushPersist(queued.reason, queued.force, queued.captureWatchHistory);
        }
      });

      inFlightRef.current = task;
      return task;
    };

    const interval = window.setInterval(() => {
      if (video.paused || video.seeking || video.ended) {
        return;
      }
      void flushPersist("interval");
    }, REMOTE_SAVE_INTERVAL_MS);

    const onTimeUpdate = () => {
      const currentSecond = Math.floor(video.currentTime);
      if (currentSecond === lastCheckpointSecondRef.current) {
        return;
      }
      checkpoint(buildSnapshot());
    };

    const onPause = () => void flushPersist("pause", true, true);
    const onSeeked = () => void flushPersist("seeked", true);
    const onEnded = () => void flushPersist("ended", true, true);
    const onRateChange = () => void flushPersist("ratechange", true);
    const onVolumeChange = () => void flushPersist("volumechange", true);
    const onBeforeUnload = () => void flushPersist("beforeunload", true, true);
    const onPageHide = () => void flushPersist("pagehide", true, true);
    const onWindowBlur = () => void flushPersist("blur", true, true);
    const onVisibilityChange = () => {
      if (document.visibilityState === "hidden") {
        void flushPersist("visibilitychange", true, true);
      }
    };

    let unlistenCloseRequested: (() => void) | null = null;
    if (isTauriRuntime()) {
      void getCurrentWindow()
        .onCloseRequested(() => {
          void flushPersist("close-requested", true, true);
        })
        .then((unlisten) => {
          unlistenCloseRequested = unlisten;
        })
        .catch(() => {
          unlistenCloseRequested = null;
        });
    }

    video.addEventListener("pause", onPause);
    video.addEventListener("seeked", onSeeked);
    video.addEventListener("ended", onEnded);
    video.addEventListener("ratechange", onRateChange);
    video.addEventListener("volumechange", onVolumeChange);
    video.addEventListener("timeupdate", onTimeUpdate);
    window.addEventListener("blur", onWindowBlur);
    window.addEventListener("beforeunload", onBeforeUnload);
    window.addEventListener("pagehide", onPageHide);
    document.addEventListener("visibilitychange", onVisibilityChange);

    return () => {
      window.clearInterval(interval);
      video.removeEventListener("pause", onPause);
      video.removeEventListener("seeked", onSeeked);
      video.removeEventListener("ended", onEnded);
      video.removeEventListener("ratechange", onRateChange);
      video.removeEventListener("volumechange", onVolumeChange);
      video.removeEventListener("timeupdate", onTimeUpdate);
      window.removeEventListener("blur", onWindowBlur);
      window.removeEventListener("beforeunload", onBeforeUnload);
      window.removeEventListener("pagehide", onPageHide);
      document.removeEventListener("visibilitychange", onVisibilityChange);
      unlistenCloseRequested?.();
      void flushPersist("cleanup", true, true);
    };
  }, [lessonId, thresholdPercent, videoRef]);
}
