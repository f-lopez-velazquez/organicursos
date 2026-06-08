import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { useRef } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { useLessonAutosave } from "@/features/player/services/useLessonAutosave";
import { atlasApi } from "@/lib/api/atlas-api";
import { mockSettings } from "@/lib/api/mock-data";
import * as lessonResumeCache from "@/features/player/services/lesson-resume-cache";
import { useAppStore } from "@/store/app-store";

function AutosaveHarness() {
  const videoRef = useRef<HTMLVideoElement>(null);
  useLessonAutosave({ lessonId: 910, videoRef });
  return <video ref={videoRef} data-testid="lesson-video" />;
}

describe("useLessonAutosave", () => {
  beforeEach(() => {
    vi.restoreAllMocks();
    useAppStore.setState({ settings: mockSettings });
  });

  it("guarda un checkpoint local rapido y persiste al pausar", async () => {
    vi.spyOn(atlasApi, "saveLessonProgress").mockResolvedValue(undefined);
    const checkpointSpy = vi.spyOn(lessonResumeCache, "writeLessonResumeCheckpoint");

    render(<AutosaveHarness />);

    const video = screen.getByTestId("lesson-video") as HTMLVideoElement;
    Object.defineProperty(video, "duration", {
      configurable: true,
      value: 1800,
    });
    video.currentTime = 642;
    video.playbackRate = 1.25;
    video.volume = 0.8;

    fireEvent.timeUpdate(video);

    expect(checkpointSpy).toHaveBeenCalledWith(expect.objectContaining({
      lessonId: 910,
      currentTimeSeconds: 642,
      progressPercent: 36,
      completed: false,
      speed: 1.25,
      volume: expect.any(Number),
      savedAt: expect.any(String),
    }));

    fireEvent.pause(video);

    await waitFor(() =>
      expect(atlasApi.saveLessonProgress).toHaveBeenCalledWith({
        lessonId: 910,
        currentTimeSeconds: 642,
        speed: 1.25,
        volume: 0.8,
        completed: false,
        captureWatchHistory: true,
      }),
    );
  });

  it("persiste avance periodico mientras el video sigue reproduciendose", async () => {
    vi.useFakeTimers();
    const saveSpy = vi.spyOn(atlasApi, "saveLessonProgress").mockResolvedValue(undefined);

    render(<AutosaveHarness />);

    const video = screen.getByTestId("lesson-video") as HTMLVideoElement;
    Object.defineProperty(video, "duration", {
      configurable: true,
      value: 1800,
    });
    Object.defineProperty(video, "paused", {
      configurable: true,
      get: () => false,
    });
    Object.defineProperty(video, "seeking", {
      configurable: true,
      get: () => false,
    });
    Object.defineProperty(video, "ended", {
      configurable: true,
      get: () => false,
    });

    video.currentTime = 120;
    fireEvent.timeUpdate(video);

    await vi.advanceTimersByTimeAsync(4100);
    await Promise.resolve();

    expect(saveSpy).toHaveBeenCalledWith({
      lessonId: 910,
      currentTimeSeconds: 120,
      speed: 1,
      volume: 1,
      completed: false,
      captureWatchHistory: false,
    });

    vi.useRealTimers();
  });
});
