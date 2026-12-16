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
  const [altHeld, setAltHeld] = useState(false);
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
    const nx = (clientX - rect.left) / rect.width;
    const ny = (clientY - rect.top) / rect.height;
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

      setAltHeld(altKey);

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
    setAltHeld(e.altKey);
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
    setAltHeld(false);
    if (e.currentTarget.hasPointerCapture(e.pointerId)) {
      e.currentTarget.releasePointerCapture(e.pointerId);
    }
    updateFromPointer(e.clientX, e.clientY, e.altKey, true);
  };

  const degX = mmToDeg(clampedX);
  const degY = mmToDeg(clampedY);
  const hLabel =
    Math.abs(degX) < 0.4
      ? "0° CENTER"
      : `${Math.abs(degX).toFixed(0)}° ${degX < 0 ? "LEFT" : "RIGHT"}`;
  const vLabel =
    Math.abs(degY) < 0.4
      ? "0° LEVEL"
      : `${degY > 0 ? "+" : "-"}${Math.abs(degY).toFixed(0)}° ${degY > 0 ? "UP" : "DOWN"}`;

  const snappedX = dragging && !altHeld && clampedX === 0;
  const snappedY = dragging && !altHeld && clampedY === 0;

  return (
    <div className="vf-studio-wrap">
      <div className="vf-studio-head">
        <span className="tech-label tech-label-bright">HEADSET FOV OVERLAY PLACEMENT</span>
        <div className="vf-studio-head-right">
          <span className="vf-coord-pill">
            {hLabel} // {vLabel}
          </span>
          <button
            type="button"
            className="hw-btn hw-btn-sm"
            onClick={() => {
              latestPosRef.current = { x: 0, y: 0 };
              setPos({ x: 0, y: 0 });
              onChange(0, 0);
            }}
          >
            CENTER
          </button>
          <button type="button" className="hw-btn hw-btn-sm" onClick={onReset}>
            RESET
          </button>
        </div>
      </div>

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
        {/* Perimeter Degree Ticks */}
        <div className="fov-perimeter-top" />
        <div className="fov-perimeter-bottom" />
        <div className="fov-perimeter-left" />
        <div className="fov-perimeter-right" />

        {/* Crosshair Axes & Dashed Optical Sweet Spot */}
        <div className={`fov-axis-v ${snappedX ? "snapped" : ""}`} />
        <div className={`fov-axis-h ${snappedY ? "snapped" : ""}`} />
        <div className="fov-sweetspot">
          <span className="fov-sweetspot-label">SWEET SPOT</span>
        </div>
        <div className="fov-center-dot" />

        {/* Telemetry Stamps */}
        <span className="fov-stamp fov-stamp-tl">HMD FOV (~77° × 58°)</span>
        <span className="fov-stamp fov-stamp-tr">
          {altHeld ? "SNAP: FREE [ALT]" : "SNAP: AXIS"}
        </span>
        <span className="fov-stamp fov-stamp-br">
          {(clampedX / 10).toFixed(1)} cm, {(clampedY / 10).toFixed(1)} cm
        </span>

        {/* Draggable HUD Preview */}
        <div
          className={`fov-hud-box ${dragging ? "dragging" : ""}`}
          style={{
            left: `${leftPct}%`,
            top: `${topPct}%`,
            width: displayMode === "fps-only" ? "auto" : `${Math.max(hudWidthPct, 14)}%`,
            minWidth: displayMode === "fps-only" ? 42 : 96,
            height: displayMode === "full" ? `${Math.max(hudHeightPct, 16)}%` : "auto",
            backgroundColor:
              displayMode === "fps-only"
                ? `rgba(9, 9, 8, ${clamp(opacityPct, 0, 100) / 100})`
                : `rgba(9, 9, 8, ${clamp(opacityPct, 20, 100) / 100})`,
          }}
        >
          {displayMode === "fps-only" ? (
            <span className="fov-hud-fps-num">90</span>
          ) : displayMode === "compact" ? (
            <div className="fov-hud-compact-inner">
              <span style={{ fontWeight: 600 }}>90 FPS</span>
              <span className="text-muted">|</span>
              <span className="text-bone">8.4ms</span>
            </div>
          ) : (
            <div className="fov-hud-full-inner">
              <div className="fov-hud-full-row">
                <span className="text-muted">FPS</span>
                <span className="text-phosphor" style={{ fontWeight: 600 }}>
                  90.0
                </span>
              </div>
              <div className="fov-hud-full-row">
                <span className="text-muted">GPU</span>
                <span className="text-bone">7.8ms</span>
              </div>
              <div className="fov-hud-full-row">
                <span className="text-muted">CPU</span>
                <span className="text-bone">4.2ms</span>
              </div>
            </div>
          )}
        </div>
      </div>

      <div className="vf-footer-tip">
        DRAG OVERLAY INSIDE VIEWFINDER • HOLD [ALT] TO DISABLE CENTER-AXIS SNAPPING • UPDATES LIVE IN VR
      </div>
    </div>
  );
};
