import React, { useCallback, useEffect, useRef, useState } from "react";
import type { HudDisplayMode } from "../types";

export const FOV_HALF_X_MM = 800; // ±0.80m at z = -1.0m (~77° H usable FOV)
export const FOV_HALF_Y_MM = 550; // ±0.55m at z = -1.0m (~58° V usable FOV)
export const DEFAULT_HEAD_OFFSET_X_MM = -280;
export const DEFAULT_HEAD_OFFSET_Y_MM = 220;

const BASE_HUD_WIDTH_MM = 280;
const BASE_FPS_ONLY_WIDTH_MM = 72;
const FULL_ASPECT = 480 / 800;
const COMPACT_ASPECT = 72 / 800;
const FPS_ONLY_ASPECT = 60 / 120;
const SNAP_THRESHOLD_MM = 14;
const LIVE_PUSH_INTERVAL_MS = 50;

interface FovPositionPadProps {
  offsetXMm: number;
  offsetYMm: number;
  scalePct: number;
  opacityPct: number;
  displayMode: HudDisplayMode;
  onChange: (xMm: number, yMm: number) => void;
  onReset: () => void;
}

function clamp(v: number, min: number, max: number): number {
  return Math.max(min, Math.min(max, v));
}

function mmToDeg(mm: number): number {
  return (Math.atan(mm / 1000) * 180) / Math.PI;
}

export const FovPositionPad: React.FC<FovPositionPadProps> = ({
  offsetXMm,
  offsetYMm,
  scalePct,
  opacityPct,
  displayMode,
  onChange,
  onReset,
}) => {
  const padRef = useRef<HTMLDivElement | null>(null);
  const draggingRef = useRef(false);
  const grabOffsetRef = useRef<{ dxMm: number; dyMm: number }>({ dxMm: 0, dyMm: 0 });
  const lastPushRef = useRef<number>(0);
  const pendingTimerRef = useRef<number | null>(null);
  const latestPosRef = useRef<{ x: number; y: number }>({ x: offsetXMm, y: offsetYMm });

  const [dragging, setDragging] = useState(false);
  const [pos, setPos] = useState<{ x: number; y: number }>({
    x: offsetXMm,
    y: offsetYMm,
  });

  // Sync from external settings updates when not actively dragging
  useEffect(() => {
    if (!draggingRef.current) {
      setPos({ x: offsetXMm, y: offsetYMm });
      latestPosRef.current = { x: offsetXMm, y: offsetYMm };
    }
  }, [offsetXMm, offsetYMm]);

  useEffect(() => {
    return () => {
      if (pendingTimerRef.current !== null) {
        window.clearTimeout(pendingTimerRef.current);
      }
    };
  }, []);

  const scale = clamp(scalePct, 50, 200) / 100;
  const hudWmm =
    (displayMode === "fps-only" ? BASE_FPS_ONLY_WIDTH_MM : BASE_HUD_WIDTH_MM) * scale;
  const hudHmm =
    hudWmm *
    (displayMode === "fps-only"
      ? FPS_ONLY_ASPECT
      : displayMode === "compact"
      ? COMPACT_ASPECT
      : FULL_ASPECT);

  const maxX = Math.max(0, Math.round(FOV_HALF_X_MM - hudWmm / 2));
  const maxY = Math.max(0, Math.round(FOV_HALF_Y_MM - hudHmm / 2));

  const clampedX = clamp(pos.x, -maxX, maxX);
  const clampedY = clamp(pos.y, -maxY, maxY);

  const hudWidthPct = (hudWmm / (FOV_HALF_X_MM * 2)) * 100;
  const hudHeightPct = (hudHmm / (FOV_HALF_Y_MM * 2)) * 100;
  const leftPct = ((clampedX + FOV_HALF_X_MM) / (FOV_HALF_X_MM * 2)) * 100;
  const topPct = ((FOV_HALF_Y_MM - clampedY) / (FOV_HALF_Y_MM * 2)) * 100;

  const scheduleLivePush = useCallback(
    (x: number, y: number, immediate: boolean) => {
      const now = performance.now();
      if (immediate) {
        if (pendingTimerRef.current !== null) {
          window.clearTimeout(pendingTimerRef.current);
          pendingTimerRef.current = null;
        }
        lastPushRef.current = now;
        onChange(x, y);
        return;
      }

      const elapsed = now - lastPushRef.current;
      if (elapsed >= LIVE_PUSH_INTERVAL_MS) {
        lastPushRef.current = now;
        onChange(x, y);
      } else if (pendingTimerRef.current === null) {
        pendingTimerRef.current = window.setTimeout(() => {
          pendingTimerRef.current = null;
          lastPushRef.current = performance.now();
          onChange(latestPosRef.current.x, latestPosRef.current.y);
        }, LIVE_PUSH_INTERVAL_MS - elapsed);
      }
    },
    [onChange]
  );

  const clientToFovMm = useCallback((clientX: number, clientY: number) => {
    const el = padRef.current;
    if (!el) return null;
    const rect = el.getBoundingClientRect();
    if (rect.width <= 0 || rect.height <= 0) return null;
    const nx = (clientX - rect.left) / rect.width; // 0..1 (left..right)
    const ny = (clientY - rect.top) / rect.height; // 0..1 (top..bottom)
    const xMm = (nx * 2 - 1) * FOV_HALF_X_MM;
    const yMm = (1 - ny * 2) * FOV_HALF_Y_MM;
    return { xMm, yMm };
  }, []);

  const updateFromPointer = useCallback(
    (clientX: number, clientY: number, altKey: boolean, immediate: boolean) => {
      const raw = clientToFovMm(clientX, clientY);
      if (!raw) return;
      let nextX = raw.xMm - grabOffsetRef.current.dxMm;
      let nextY = raw.yMm - grabOffsetRef.current.dyMm;

      if (!altKey) {
        if (Math.abs(nextX) <= SNAP_THRESHOLD_MM) nextX = 0;
        if (Math.abs(nextY) <= SNAP_THRESHOLD_MM) nextY = 0;
      }

      const rx = Math.round(clamp(nextX, -maxX, maxX));
      const ry = Math.round(clamp(nextY, -maxY, maxY));
      latestPosRef.current = { x: rx, y: ry };
      setPos({ x: rx, y: ry });
      scheduleLivePush(rx, ry, immediate);
    },
    [clientToFovMm, maxX, maxY, scheduleLivePush]
  );

  const handlePadPointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    e.preventDefault();
    const raw = clientToFovMm(e.clientX, e.clientY);
    if (!raw) return;

    // Check if pointer started inside the HUD box; if so preserve grab offset so it doesn't jump
    const hitHalfW = Math.max(hudWmm / 2, 70);
    const hitHalfH = Math.max(hudHmm / 2, 48);
    const insideHud =
      Math.abs(raw.xMm - clampedX) <= hitHalfW &&
      Math.abs(raw.yMm - clampedY) <= hitHalfH;

    if (insideHud) {
      grabOffsetRef.current = {
        dxMm: raw.xMm - clampedX,
        dyMm: raw.yMm - clampedY,
      };
    } else {
      grabOffsetRef.current = { dxMm: 0, dyMm: 0 };
    }

    draggingRef.current = true;
    setDragging(true);
    e.currentTarget.setPointerCapture(e.pointerId);

    if (!insideHud) {
      updateFromPointer(e.clientX, e.clientY, e.altKey, false);
    }
  };

  const handlePadPointerMove = (e: React.PointerEvent<HTMLDivElement>) => {
    if (!draggingRef.current) return;
    e.preventDefault();
    updateFromPointer(e.clientX, e.clientY, e.altKey, false);
  };

  const handlePadPointerUp = (e: React.PointerEvent<HTMLDivElement>) => {
    if (!draggingRef.current) return;
    draggingRef.current = false;
    setDragging(false);
    if (e.currentTarget.hasPointerCapture(e.pointerId)) {
      e.currentTarget.releasePointerCapture(e.pointerId);
    }
    updateFromPointer(e.clientX, e.clientY, e.altKey, true);
  };

  const degX = mmToDeg(clampedX);
  const degY = mmToDeg(clampedY);
  const hLabel =
    Math.abs(degX) < 0.4
      ? "0° Center"
      : `${Math.abs(degX).toFixed(0)}° ${degX < 0 ? "Left" : "Right"}`;
  const vLabel =
    Math.abs(degY) < 0.4
      ? "0° Level"
      : `${Math.abs(degY).toFixed(0)}° ${degY > 0 ? "Up" : "Down"}`;

  const snappedX = dragging && clampedX === 0;
  const snappedY = dragging && clampedY === 0;

  return (
    <div className="subpanel" style={{ marginTop: 12, gap: 12 }}>
      <div
        className="row"
        style={{ justifyContent: "space-between", flexWrap: "wrap", gap: 8 }}
      >
        <div>
          <span className="setting-label" style={{ fontSize: 13 }}>
            Headset FOV Overlay Placement
          </span>
          <div className="muted" style={{ fontSize: 11.5, marginTop: 2 }}>
            Drag the overlay anywhere inside your headset view. Updates live in VR.
          </div>
        </div>
        <div className="row" style={{ gap: 8, flexWrap: "wrap" }}>
          <span className="badge badge-neutral mono" style={{ fontSize: 11 }}>
            {hLabel} · {vLabel}
          </span>
          <button
            type="button"
            className="btn btn-sm btn-secondary"
            onClick={() => {
              latestPosRef.current = { x: 0, y: 0 };
              setPos({ x: 0, y: 0 });
              onChange(0, 0);
            }}
          >
            Center
          </button>
          <button
            type="button"
            className="btn btn-sm btn-secondary"
            onClick={onReset}
          >
            Reset
          </button>
        </div>
      </div>

      <div className="fov-pad-wrap">
        <div
          ref={padRef}
          className={`fov-pad ${dragging ? "dragging" : ""}`}
          onPointerDown={handlePadPointerDown}
          onPointerMove={handlePadPointerMove}
          onPointerUp={handlePadPointerUp}
          onPointerCancel={handlePadPointerUp}
          role="slider"
          aria-label="Headset FOV overlay position"
          aria-valuetext={`${hLabel}, ${vLabel}`}
          tabIndex={0}
        >
          {/* Optical lens vignette & grid */}
          <div className="fov-pad-grid" />

          {/* Dashed optical sweet-spot ring */}
          <div className="fov-pad-sweetspot">
            <span className="fov-pad-sweetspot-label">Sweet Spot</span>
          </div>

          {/* Center gaze crosshair */}
          <div className={`fov-pad-axis-v ${snappedX ? "snapped" : ""}`} />
          <div className={`fov-pad-axis-h ${snappedY ? "snapped" : ""}`} />
          <div className="fov-pad-center-dot" />

          {/* Corner FOV hints */}
          <span className="fov-pad-corner top-left">HMD FOV (~77° × 58°)</span>
          <span className="fov-pad-corner bottom-right mono">
            {(clampedX / 10).toFixed(1)} cm, {(clampedY / 10).toFixed(1)} cm
          </span>

          {/* Draggable HUD overlay preview */}
          <div
            className={`fov-hud-box ${displayMode} ${dragging ? "dragging" : ""}`}
            style={{
              left: `${leftPct}%`,
              top: `${topPct}%`,
              width: `${hudWidthPct}%`,
              height: displayMode === "full" ? `${hudHeightPct}%` : undefined,
              minHeight:
                displayMode === "compact"
                  ? Math.max(16, hudHeightPct * 2.4)
                  : displayMode === "fps-only"
                  ? Math.max(18, hudHeightPct * 1.4)
                  : 24,
              backgroundColor:
                displayMode === "fps-only"
                  ? "transparent"
                  : `rgba(11, 16, 24, ${clamp(opacityPct, 20, 100) / 100})`,
            }}
          >
            {displayMode === "fps-only" ? (
              <div className="fov-hud-fps-only-inner">
                <span className="fov-hud-fps-num">90</span>
              </div>
            ) : displayMode === "compact" ? (
              <div className="fov-hud-compact-inner">
                <span className="fov-hud-fps-num">90</span>
                <span className="fov-hud-chip">GPU</span>
                <span className="fov-hud-chip">CPU</span>
                <span className="fov-hud-chip">VRAM</span>
              </div>
            ) : (
              <div className="fov-hud-full-inner">
                <div className="fov-hud-ring">
                  <span>90</span>
                </div>
                <div className="fov-hud-graphs">
                  <div className="fov-hud-bar cyan" />
                  <div className="fov-hud-bar indigo" />
                  <div className="fov-hud-bar green" />
                </div>
              </div>
            )}
          </div>
        </div>
      </div>

      <div className="muted" style={{ fontSize: 11.5 }}>
        Tip: Hold <span className="mono">Alt</span> while dragging to disable center-axis
        snapping. The overlay scales live with the HUD Scale &amp; Display Mode settings above.
      </div>
    </div>
  );
};
