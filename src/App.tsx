import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { open } from "@tauri-apps/plugin-dialog";
import { check, type Update } from "@tauri-apps/plugin-updater";
import { relaunch } from "@tauri-apps/plugin-process";
import {
  AlertTriangle,
  ArrowUpCircle,
  ChevronDown,
  ChevronUp,
  Download,
  FolderOpen,
  Gamepad2,
  Play,
  Plus,
  RefreshCw,
  RotateCcw,
  Search,
  Shield,
  Upload,
} from "lucide-react";
import type {
  AppSettings,
  DownloadProgress,
  GameStatusBundle,
  HudAnchor,
  HudDisplayMode,
  InstalledModStatus,
  LaunchEvent,
  LauncherInfo,
  LauncherReleaseInfo,
  ModReleaseInfo,
  PerfMonitorSettings,
  PerfMonitorStatus,
  RecordingCorner,
  UevrConnectionState,
  UevrReleaseInfo,
  UevrSource,
  UserGameSettings,
} from "./types";
import { getGameVisual } from "./gameArt";
import {
  DEFAULT_HEAD_OFFSET_X_MM,
  DEFAULT_HEAD_OFFSET_Y_MM,
  FovPositionPad,
} from "./components/FovPositionPad";

type ActiveScreen = "library" | "config" | "settings";
type SettingsTab = "hud" | "updates";

function inferUevrSource(tag: string): UevrSource {
  return tag.startsWith("joeyhodge-") ? "joeyhodge" : "praydog";
}

function formatUevrSource(source: UevrSource): string {
  return source === "joeyhodge" ? "Joey Hodge Fork" : "Praydog";
}

function formatBytes(bytes: number): string {
  if (bytes <= 0) return "0 B";
  const units = ["B", "KB", "MB", "GB"];
  let i = 0;
  let val = bytes;
  while (val >= 1024 && i < units.length - 1) {
    val /= 1024;
    i++;
  }
  return `${val.toFixed(1)} ${units[i]}`;
}

function formatShortDate(iso: string | null | undefined): string {
  if (!iso) return "";
  return iso.split("T")[0] ?? "";
}

function parseSemver(tag: string | null | undefined): [number, number, number] | null {
  if (!tag) return null;
  const match = tag.trim().match(/^v?(\d+)\.(\d+)(?:\.(\d+))?/i);
  if (!match) return null;
  return [Number(match[1]), Number(match[2]), Number(match[3] ?? 0)];
}

function compareSemver(a: [number, number, number], b: [number, number, number]): number {
  if (a[0] !== b[0]) return a[0] - b[0];
  if (a[1] !== b[1]) return a[1] - b[1];
  return a[2] - b[2];
}

interface ModUpdateInfo {
  status: "not_installed" | "up_to_date" | "update_available" | "installed";
  installedVersion: string | null;
  latestRelease: ModReleaseInfo | null;
  updateAvailable: boolean;
}

function getModUpdateInfo(
  modStatus: InstalledModStatus,
  releases: ModReleaseInfo[]
): ModUpdateInfo {
  const latestRelease = releases.find((m) => !m.prerelease) ?? releases[0] ?? null;
  if (!modStatus.profileExists) {
    return {
      status: "not_installed",
      installedVersion: null,
      latestRelease,
      updateAvailable: false,
    };
  }

  const installedVersion = modStatus.installedVersion ?? "Installed";
  if (!latestRelease) {
    return {
      status: "installed",
      installedVersion,
      latestRelease: null,
      updateAvailable: false,
    };
  }

  if (installedVersion.trim().toLowerCase() === latestRelease.tag.trim().toLowerCase()) {
    return {
      status: "up_to_date",
      installedVersion,
      latestRelease,
      updateAvailable: false,
    };
  }

  const latestVer = parseSemver(latestRelease.tag);
  const installedVer = parseSemver(installedVersion);
  if (latestVer && installedVer) {
    const cmp = compareSemver(latestVer, installedVer);
    if (cmp > 0) {
      return {
        status: "update_available",
        installedVersion,
        latestRelease,
        updateAvailable: true,
      };
    }
    return {
      status: "up_to_date",
      installedVersion,
      latestRelease,
      updateAvailable: false,
    };
  }

  return {
    status: "update_available",
    installedVersion,
    latestRelease,
    updateAvailable: true,
  };
}

function MechSwitch({
  checked,
  onChange,
  label,
  disabled = false,
}: {
  checked: boolean;
  onChange: (next: boolean) => void;
  label: string;
  disabled?: boolean;
}) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={checked}
      aria-label={label}
      disabled={disabled}
      className="mech-switch"
      onClick={() => onChange(!checked)}
    >
      <span className="mech-switch-thumb" />
    </button>
  );
}

function HardwareFader({
  label,
  valueDisplay,
  min,
  max,
  step,
  value,
  disabled = false,
  ticks,
  onChange,
}: {
  label: string;
  valueDisplay: string;
  min: number;
  max: number;
  step: number;
  value: number;
  disabled?: boolean;
  ticks?: string[];
  onChange: (val: number) => void;
}) {
  return (
    <div style={{ opacity: disabled ? 0.42 : 1 }}>
      <div className="hud-fader-head">
        <span className="tech-label">{label}</span>
        <span className="hud-fader-val">{valueDisplay}</span>
      </div>
      <div className="hardware-fader-wrap">
        <input
          type="range"
          min={min}
          max={max}
          step={step}
          value={value}
          disabled={disabled}
          onChange={(e) => onChange(Number(e.target.value))}
          className="hardware-fader"
        />
        <div className="fader-ruler" />
      </div>
      {ticks && ticks.length > 0 && (
        <div className="fader-ticks-labels">
          {ticks.map((t, i) => (
            <span key={i}>{t}</span>
          ))}
        </div>
      )}
    </div>
  );
}

export default function App() {
  const [activeScreen, setActiveScreen] = useState<ActiveScreen>("library");
  const [settingsTab, setSettingsTab] = useState<SettingsTab>("hud");
  const [selectedGameId, setSelectedGameId] = useState<string | null>(null);
  const [libraryQuery, setLibraryQuery] = useState("");

  const [bundles, setBundles] = useState<GameStatusBundle[]>([]);
  const [appSettings, setAppSettings] = useState<AppSettings | null>(null);
  const [isAdmin, setIsAdmin] = useState(false);

  const [uevrReleases, setUevrReleases] = useState<UevrReleaseInfo[]>([]);
  const [loadingUevr, setLoadingUevr] = useState(false);
  const [uevrError, setUevrError] = useState<string | null>(null);

  const [modReleasesByGame, setModReleasesByGame] = useState<Record<string, ModReleaseInfo[]>>({});
  const [loadingModsByGame, setLoadingModsByGame] = useState<Record<string, boolean>>({});
  const [modErrorByGame, setModErrorByGame] = useState<Record<string, string | null>>({});
  const [selectedModTag, setSelectedModTag] = useState<string>("");
  const fetchedModGamesRef = useRef<Set<string>>(new Set());

  const [downloadProg, setDownloadProg] = useState<DownloadProgress | null>(null);
  const [launchStatus, setLaunchStatus] = useState<LaunchEvent | null>(null);
  const [busyLaunch, setBusyLaunch] = useState(false);
  const [busyInstall, setBusyInstall] = useState(false);
  const [errorBanner, setErrorBanner] = useState<string | null>(null);
  const [showCustomUevr, setShowCustomUevr] = useState(false);
  const [showCustomMod, setShowCustomMod] = useState(false);
  const [uevrFork, setUevrFork] = useState<UevrSource>("praydog");

  const [uevrConn, setUevrConn] = useState<UevrConnectionState>({
    connected: false,
    pid: 0,
    gamePath: "",
    commandThreadId: 0,
  });

  // OpenXR Performance Monitor HUD state
  const [perfStatus, setPerfStatus] = useState<PerfMonitorStatus | null>(null);
  const [busyPerfToggle, setBusyPerfToggle] = useState(false);

  // Launcher self-update & rollback state
  const [launcherInfo, setLauncherInfo] = useState<LauncherInfo | null>(null);
  const [availableUpdate, setAvailableUpdate] = useState<Update | null>(null);
  const [fallbackLatestRelease, setFallbackLatestRelease] = useState<LauncherReleaseInfo | null>(null);
  const [checkingLauncherUpdate, setCheckingLauncherUpdate] = useState(false);
  const [launcherUpdateStatus, setLauncherUpdateStatus] = useState<string | null>(null);
  const [launcherUpdateError, setLauncherUpdateError] = useState<string | null>(null);
  const [installingLauncherUpdate, setInstallingLauncherUpdate] = useState(false);
  const [launcherReleases, setLauncherReleases] = useState<LauncherReleaseInfo[]>([]);
  const [loadingLauncherReleases, setLoadingLauncherReleases] = useState(false);
  const [launcherReleasesError, setLauncherReleasesError] = useState<string | null>(null);
  const [showLauncherHistory, setShowLauncherHistory] = useState(false);
  const [selectedLauncherTag, setSelectedLauncherTag] = useState<string>("");
  const [confirmRollbackTag, setConfirmRollbackTag] = useState<string | null>(null);

  const [logs, setLogs] = useState<string[]>([]);
  const addLog = useCallback((msg: string) => {
    const ts = new Date().toLocaleTimeString([], { hour12: false });
    setLogs((prev) => [`[${ts}] ${msg}`, ...prev].slice(0, 80));
  }, []);

  const refreshState = useCallback(async () => {
    try {
      const [gBundles, settings, admin] = await invoke<
        [GameStatusBundle[], AppSettings, boolean]
      >("get_app_state");
      setBundles(gBundles);
      setAppSettings(settings);
      setIsAdmin(admin);
    } catch (e) {
      setErrorBanner(String(e));
    }
  }, []);

  // Auto-select first enabled game when bundles load
  useEffect(() => {
    if (bundles.length === 0) return;
    if (!selectedGameId || !bundles.some((b) => b.game.id === selectedGameId)) {
      const firstEnabled = bundles.find((b) => !b.game.disabled) ?? bundles[0];
      setSelectedGameId(firstEnabled.game.id);
    }
  }, [bundles, selectedGameId]);

  const activeBundle = useMemo(
    () =>
      (selectedGameId
        ? bundles.find((b) => b.game.id === selectedGameId)
        : null) ??
      bundles[0] ??
      null,
    [bundles, selectedGameId]
  );

  const filteredBundles = useMemo(() => {
    const q = libraryQuery.trim().toLowerCase();
    if (!q) return bundles;
    return bundles.filter(
      (b) =>
        b.game.name.toLowerCase().includes(q) ||
        b.game.subtitle.toLowerCase().includes(q)
    );
  }, [bundles, libraryQuery]);

  // Keyboard ArrowUp / ArrowDown navigation on Library screen
  useEffect(() => {
    const handleKeyDown = (e: KeyboardEvent) => {
      if (activeScreen !== "library") return;
      const tag = (document.activeElement?.tagName ?? "").toUpperCase();
      if (tag === "INPUT" || tag === "SELECT" || tag === "TEXTAREA") return;
      if (filteredBundles.length === 0) return;

      const idx = filteredBundles.findIndex((b) => b.game.id === activeBundle?.game.id);
      if (e.key === "ArrowDown") {
        e.preventDefault();
        const next = filteredBundles[(idx + 1 + filteredBundles.length) % filteredBundles.length];
        if (next) setSelectedGameId(next.game.id);
      } else if (e.key === "ArrowUp") {
        e.preventDefault();
        const prev = filteredBundles[(idx - 1 + filteredBundles.length) % filteredBundles.length];
        if (prev) setSelectedGameId(prev.game.id);
      }
    };
    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, [activeScreen, filteredBundles, activeBundle?.game.id]);

  const loadUevrList = useCallback(async () => {
    setLoadingUevr(true);
    setUevrError(null);
    try {
      const list = await invoke<UevrReleaseInfo[]>("get_uevr_releases");
      setUevrReleases(list);
    } catch (e) {
      setUevrError(String(e));
      try {
        const local = await invoke<UevrReleaseInfo[]>("get_installed_uevr");
        setUevrReleases(local);
      } catch {
        // ignore
      }
    } finally {
      setLoadingUevr(false);
    }
  }, []);

  const loadModList = useCallback(async (gameId: string, repo: string | null) => {
    if (!repo) {
      setModReleasesByGame((prev) => ({ ...prev, [gameId]: [] }));
      setModErrorByGame((prev) => ({ ...prev, [gameId]: null }));
      return;
    }
    setLoadingModsByGame((prev) => ({ ...prev, [gameId]: true }));
    setModErrorByGame((prev) => ({ ...prev, [gameId]: null }));
    try {
      const list = await invoke<ModReleaseInfo[]>("get_mod_releases", { repo });
      setModReleasesByGame((prev) => ({ ...prev, [gameId]: list }));
    } catch (e) {
      setModErrorByGame((prev) => ({ ...prev, [gameId]: String(e) }));
    } finally {
      setLoadingModsByGame((prev) => ({ ...prev, [gameId]: false }));
    }
  }, []);

  const loadLauncherReleases = useCallback(async () => {
    setLoadingLauncherReleases(true);
    setLauncherReleasesError(null);
    try {
      const list = await invoke<LauncherReleaseInfo[]>("get_launcher_releases");
      setLauncherReleases(list);
      return list;
    } catch (e) {
      setLauncherReleasesError(String(e));
      return [] as LauncherReleaseInfo[];
    } finally {
      setLoadingLauncherReleases(false);
    }
  }, []);

  const didStartupUpdateCheckRef = useRef(false);

  const checkForLauncherUpdate = useCallback(
    async (silent = false) => {
      setCheckingLauncherUpdate(true);
      if (!silent) {
        setLauncherUpdateError(null);
        setLauncherUpdateStatus(null);
      }
      try {
        const update = await check();
        if (update) {
          setAvailableUpdate(update);
          setFallbackLatestRelease(null);
          setLauncherUpdateStatus(`Update available: v${update.version}`);
          if (!silent) {
            addLog(`Launcher update available: v${update.version}`);
          }
          return;
        }
        setAvailableUpdate(null);
        setFallbackLatestRelease(null);
        if (!silent) {
          setLauncherUpdateStatus("You are on the latest version.");
        }
      } catch (e) {
        if (!silent) {
          try {
            const info = await invoke<LauncherInfo>("get_launcher_info");
            setLauncherInfo(info);
            const releases = await loadLauncherReleases();
            const latest = releases.find((r) => !r.prerelease) ?? releases[0] ?? null;
            const curVer = parseSemver(info.version);
            const latestVer = parseSemver(latest?.version);
            if (latest && curVer && latestVer && compareSemver(latestVer, curVer) > 0) {
              setFallbackLatestRelease(latest);
              setLauncherUpdateStatus(`Update available: ${latest.tag}`);
              addLog(`Launcher update available: ${latest.tag}`);
            } else if (releases.length > 0) {
              setFallbackLatestRelease(null);
              setLauncherUpdateStatus("You are on the latest version.");
            } else {
              setLauncherUpdateError(`Update check failed: ${String(e)}`);
            }
          } catch (fallbackErr) {
            setLauncherUpdateError(`Update check failed: ${String(fallbackErr)}`);
          }
        }
      } finally {
        setCheckingLauncherUpdate(false);
      }
    },
    [addLog, loadLauncherReleases]
  );

  // One-time startup check for launcher info & updates
  useEffect(() => {
    if (didStartupUpdateCheckRef.current) return;
    didStartupUpdateCheckRef.current = true;
    invoke<LauncherInfo>("get_launcher_info")
      .then((info) => setLauncherInfo(info))
      .catch(() => {
        // ignore
      });
    checkForLauncherUpdate(true);
  }, [checkForLauncherUpdate]);

  const refreshPerfMonitor = useCallback(async () => {
    try {
      const st = await invoke<PerfMonitorStatus>("get_perf_monitor_status");
      setPerfStatus(st);
    } catch {
      // ignore
    }
  }, []);

  const updatePerfSettings = useCallback(
    async (patch: Partial<PerfMonitorSettings>) => {
      const current: PerfMonitorSettings = perfStatus?.settings ??
        appSettings?.perfMonitor ?? {
          layerEnabled: true,
          enabled: false,
          anchor: "head",
          position: "top-left",
          headOffsetXMm: DEFAULT_HEAD_OFFSET_X_MM,
          headOffsetYMm: DEFAULT_HEAD_OFFSET_Y_MM,
          compactMode: false,
          displayMode: "full",
          scalePct: 100,
          opacityPct: 85,
          showInRecordings: false,
          recordingCorner: "top-left",
          ctrlOffsetXMm: 0,
          ctrlOffsetYMm: 70,
          ctrlOffsetZMm: 40,
          ctrlRotPitchDeg: -30,
          ctrlRotYawDeg: 0,
          ctrlRotRollDeg: 0,
          ctrlFaceHead: false,
        };
      const next: PerfMonitorSettings = {
        ...current,
        ...patch,
        ...(patch.enabled === true ? { layerEnabled: true } : {}),
        ...(patch.layerEnabled === false ? { enabled: false } : {}),
      };
      setBusyPerfToggle(true);
      try {
        const updated = await invoke<PerfMonitorStatus>("update_perf_monitor_settings", {
          perfSettings: next,
        });
        setPerfStatus(updated);
        if (patch.layerEnabled !== undefined) {
          addLog(
            patch.layerEnabled
              ? "OpenXR Performance Layer registered in HKCU implicit layers."
              : "OpenXR Performance Layer unregistered from HKCU implicit layers (takes effect on next game launch)."
          );
        } else if (patch.enabled !== undefined) {
          addLog(
            patch.enabled
              ? "OpenXR Performance HUD shown."
              : "OpenXR Performance HUD hidden (OpenXR layer remains in standby for live toggle)."
          );
        }
      } catch (e) {
        setErrorBanner(String(e));
        addLog(`Failed to update OpenXR Performance HUD: ${e}`);
      } finally {
        setBusyPerfToggle(false);
      }
    },
    [perfStatus, appSettings, addLog]
  );

  const togglePerfEditMode = useCallback(
    async (enabled: boolean) => {
      try {
        const updated = await invoke<PerfMonitorStatus>("set_perf_monitor_edit_mode", {
          enabled,
        });
        setPerfStatus(updated);
      } catch (e) {
        setErrorBanner(String(e));
        addLog(`Failed to toggle VR placement edit mode: ${e}`);
      }
    },
    [addLog]
  );

  // Fast 250ms sync while VR Placement Edit Mode is active
  useEffect(() => {
    if (!perfStatus?.telemetry.editModeActive) return;
    const id = setInterval(() => {
      refreshPerfMonitor();
    }, 250);
    return () => clearInterval(id);
  }, [perfStatus?.telemetry.editModeActive, refreshPerfMonitor]);

  // Initial load + event listeners + live polling
  useEffect(() => {
    refreshState();
    loadUevrList();
    refreshPerfMonitor();

    const unlistenDownload = listen<DownloadProgress>("download-progress", (e) => {
      setDownloadProg(e.payload.stage === "done" ? null : e.payload);
    });
    const unlistenLaunch = listen<LaunchEvent>("launch-status", (e) => {
      setLaunchStatus(e.payload);
      addLog(e.payload.message);
    });

    const interval = setInterval(async () => {
      try {
        const conn = await invoke<UevrConnectionState>("get_uevr_connection");
        setUevrConn(conn);
        await refreshPerfMonitor();
        await refreshState();
      } catch {
        // ignore polling error
      }
    }, 2500);

    return () => {
      clearInterval(interval);
      unlistenDownload.then((fn) => fn());
      unlistenLaunch.then((fn) => fn());
    };
  }, [refreshState, loadUevrList, refreshPerfMonitor, addLog]);

  // Auto-check GitHub mod releases for all enabled games on startup
  useEffect(() => {
    for (const b of bundles) {
      if (b.game.disabled || !b.game.modGithubRepo) continue;
      if (!fetchedModGamesRef.current.has(b.game.id)) {
        fetchedModGamesRef.current.add(b.game.id);
        loadModList(b.game.id, b.game.modGithubRepo);
      }
    }
  }, [bundles, loadModList]);

  useEffect(() => {
    if (activeBundle) {
      if (
        activeBundle.game.modGithubRepo &&
        !modReleasesByGame[activeBundle.game.id] &&
        !loadingModsByGame[activeBundle.game.id]
      ) {
        loadModList(activeBundle.game.id, activeBundle.game.modGithubRepo);
      }
      const effectiveTag =
        activeBundle.settings.selectedUevrTag ??
        activeBundle.game.recommendedUevrTag ??
        "";
      setUevrFork(inferUevrSource(effectiveTag));
      setShowCustomUevr(false);
      setShowCustomMod(false);
    }
  }, [activeBundle?.game.id, activeBundle?.game.modGithubRepo, loadModList]);

  const modReleases = useMemo(
    () => (activeBundle ? modReleasesByGame[activeBundle.game.id] ?? [] : []),
    [activeBundle, modReleasesByGame]
  );

  const loadingMods = activeBundle ? Boolean(loadingModsByGame[activeBundle.game.id]) : false;
  const modError = activeBundle ? modErrorByGame[activeBundle.game.id] ?? null : null;

  useEffect(() => {
    if (!activeBundle) return;
    if (modReleases.length === 0) {
      setSelectedModTag("");
    } else if (!modReleases.some((r) => r.tag === selectedModTag)) {
      setSelectedModTag(modReleases[0].tag);
    }
  }, [activeBundle?.game.id, modReleases, selectedModTag]);

  const saveGameSettings = async (
    patch: Partial<UserGameSettings>,
    targetBundle: GameStatusBundle | null = activeBundle
  ) => {
    if (!targetBundle) return;
    const next: UserGameSettings = { ...targetBundle.settings, ...patch };
    try {
      await invoke("update_game_settings", {
        gameId: targetBundle.game.id,
        gameSettings: next,
      });
      await refreshState();
    } catch (e) {
      setErrorBanner(String(e));
    }
  };

  const recommendedUevrTag =
    activeBundle?.game.recommendedUevrTag ?? uevrReleases[0]?.tag ?? "";

  const recommendedUevrRelease = useMemo(
    () => uevrReleases.find((u) => u.tag === recommendedUevrTag) ?? null,
    [uevrReleases, recommendedUevrTag]
  );

  const isUsingRecommendedUevr =
    !activeBundle?.settings.selectedUevrTag ||
    activeBundle.settings.selectedUevrTag === activeBundle.game.recommendedUevrTag;

  const selectedUevrTag =
    activeBundle?.settings.selectedUevrTag ??
    activeBundle?.game.recommendedUevrTag ??
    uevrReleases[0]?.tag ??
    "";

  const selectedUevrRelease = useMemo(
    () => uevrReleases.find((u) => u.tag === selectedUevrTag) ?? null,
    [uevrReleases, selectedUevrTag]
  );

  const forkUevrReleases = useMemo(
    () => uevrReleases.filter((u) => u.source === uevrFork),
    [uevrReleases, uevrFork]
  );

  const anyUevrReady = useMemo(
    () => uevrReleases.some((u) => u.dllsHealthy) || Boolean(appSettings?.customUevrDir),
    [uevrReleases, appSettings]
  );

  const selectedRuntime =
    activeBundle?.settings.selectedRuntime ??
    activeBundle?.game.defaultRuntime ??
    "openxr";

  const activeModUpdate = useMemo(
    () =>
      activeBundle
        ? getModUpdateInfo(activeBundle.modStatus, modReleases)
        : null,
    [activeBundle, modReleases]
  );

  const recommendedModRelease = activeModUpdate?.latestRelease ?? null;

  const selectedModRelease = useMemo(
    () => modReleases.find((m) => m.tag === selectedModTag) ?? null,
    [modReleases, selectedModTag]
  );

  const openConfigForGame = (gameId?: string) => {
    const targetId = gameId ?? activeBundle?.game.id ?? null;
    if (!targetId) return;
    const target = bundles.find((b) => b.game.id === targetId);
    if (target?.game.disabled) return;
    setErrorBanner(null);
    setLaunchStatus(null);
    setSelectedGameId(targetId);
    setActiveScreen("config");
  };

  const handleInstallUevr = async (rel: UevrReleaseInfo, asRecommended = false) => {
    setErrorBanner(null);
    setBusyInstall(true);
    addLog(`Downloading UEVR (${formatUevrSource(rel.source)}) ${rel.displayName}...`);
    try {
      await invoke<string>("install_uevr_version", {
        tag: rel.tag,
        downloadUrl: rel.downloadUrl,
        sha256Url: rel.sha256Url,
      });
      addLog(`UEVR ${rel.tag} installed and verified!`);
      await loadUevrList();
      if (activeBundle) {
        await saveGameSettings({
          selectedUevrTag: asRecommended ? null : rel.tag,
        });
      } else {
        await refreshState();
      }
    } catch (e) {
      setErrorBanner(String(e));
      addLog(`UEVR install failed: ${e}`);
    } finally {
      setBusyInstall(false);
      setDownloadProg(null);
    }
  };

  const handleUseRecommendedUevr = async () => {
    if (!activeBundle) return;
    setUevrFork(inferUevrSource(recommendedUevrTag));
    await saveGameSettings({ selectedUevrTag: null });
    addLog("Switched back to recommended UEVR build.");
  };

  const handleForkChange = async (nextFork: UevrSource) => {
    setUevrFork(nextFork);
    const matching = uevrReleases.filter((u) => u.source === nextFork);
    const preferred = matching.find((u) => u.dllsHealthy) ?? matching[0];
    if (preferred && activeBundle) {
      await saveGameSettings({ selectedUevrTag: preferred.tag });
    }
  };

  const handleInstallModRelease = async (rel: ModReleaseInfo | null = selectedModRelease) => {
    if (!activeBundle || !rel) return;
    setErrorBanner(null);
    setBusyInstall(true);
    addLog(`Installing mod ${rel.tag} (${rel.assetName})...`);
    try {
      await invoke("install_mod_release", {
        gameId: activeBundle.game.id,
        versionLabel: rel.tag,
        downloadUrl: rel.downloadUrl,
      });
      addLog(
        `Mod ${rel.tag} cleanly installed into ${activeBundle.game.profileFolderName} (user settings preserved)!`
      );
      await refreshState();
    } catch (e) {
      setErrorBanner(String(e));
      addLog(`Mod install failed: ${e}`);
    } finally {
      setBusyInstall(false);
      setDownloadProg(null);
    }
  };

  const handleDownloadRecommendedSetup = async () => {
    if (!activeBundle) return;
    const needsUevr = !activeBundle.uevrReady;
    const needsMod = !activeBundle.modStatus.profileExists;
    if (!needsUevr && !needsMod) return;

    setErrorBanner(null);
    setBusyInstall(true);
    try {
      if (needsUevr) {
        let targetUevr = recommendedUevrRelease;
        if (!targetUevr) {
          const freshList = await invoke<UevrReleaseInfo[]>("get_uevr_releases");
          setUevrReleases(freshList);
          targetUevr =
            freshList.find((u) => u.tag === activeBundle.game.recommendedUevrTag) ??
            freshList[0] ??
            null;
        }
        if (!targetUevr || !targetUevr.downloadUrl) {
          throw new Error("Could not find the recommended UEVR release to download.");
        }
        addLog(
          `Downloading recommended UEVR (${formatUevrSource(targetUevr.source)}): ${targetUevr.displayName}...`
        );
        await invoke<string>("install_uevr_version", {
          tag: targetUevr.tag,
          downloadUrl: targetUevr.downloadUrl,
          sha256Url: targetUevr.sha256Url,
        });
        addLog(`Recommended UEVR (${targetUevr.tag}) installed!`);
        const nextSettings: UserGameSettings = {
          ...activeBundle.settings,
          selectedUevrTag: null,
        };
        await invoke("update_game_settings", {
          gameId: activeBundle.game.id,
          gameSettings: nextSettings,
        });
        setUevrFork(targetUevr.source);
      }

      if (needsMod) {
        let targetMod = recommendedModRelease;
        if (!targetMod && activeBundle.game.modGithubRepo) {
          const freshMods = await invoke<ModReleaseInfo[]>("get_mod_releases", {
            repo: activeBundle.game.modGithubRepo,
          });
          setModReleasesByGame((prev) => ({ ...prev, [activeBundle.game.id]: freshMods }));
          targetMod = freshMods.find((m) => !m.prerelease) ?? freshMods[0] ?? null;
          if (targetMod) setSelectedModTag(targetMod.tag);
        }
        if (targetMod && targetMod.downloadUrl) {
          addLog(`Downloading recommended VR mod ${targetMod.tag}...`);
          await invoke("install_mod_release", {
            gameId: activeBundle.game.id,
            versionLabel: targetMod.tag,
            downloadUrl: targetMod.downloadUrl,
          });
          addLog(`VR mod ${targetMod.tag} installed!`);
        } else if (!needsUevr) {
          throw new Error("No downloadable VR mod release found. Import a local .zip instead.");
        }
      }

      await loadUevrList();
      await refreshState();
    } catch (e) {
      setErrorBanner(String(e));
      addLog(`Recommended setup failed: ${e}`);
    } finally {
      setBusyInstall(false);
      setDownloadProg(null);
    }
  };

  const handleImportLocalModZip = async (targetBundle: GameStatusBundle | null = activeBundle) => {
    if (!targetBundle) return;
    const picked = await open({
      multiple: false,
      title: `Select ${targetBundle.game.name} VR Mod .zip`,
      filters: [{ name: "Zip Archive", extensions: ["zip"] }],
    });
    if (!picked || Array.isArray(picked)) return;
    setErrorBanner(null);
    setBusyInstall(true);
    addLog(`Importing local mod zip for ${targetBundle.game.name}: ${picked}`);
    try {
      await invoke("install_mod_local_zip", {
        gameId: targetBundle.game.id,
        zipPath: picked,
      });
      addLog("Local mod zip extracted successfully (user settings preserved).");
      await refreshState();
    } catch (e) {
      setErrorBanner(String(e));
      addLog(`Local import failed: ${e}`);
    } finally {
      setBusyInstall(false);
    }
  };

  const handleBrowseGameDir = async () => {
    if (!activeBundle) return;
    let defaultPath = activeBundle.effectiveInstallDir ?? undefined;
    if (!defaultPath) {
      try {
        const steamCommon = await invoke<string | null>("get_steam_common_dir");
        if (steamCommon) defaultPath = steamCommon;
      } catch {
        // ignore
      }
    }
    const picked = await open({
      directory: true,
      multiple: false,
      defaultPath,
      title: `Select ${activeBundle.game.name} Install Folder`,
    });
    if (!picked || Array.isArray(picked)) return;
    await saveGameSettings({ installDirOverride: picked });
    addLog(`Game install directory set to: ${picked}`);
  };

  const handleResetGameDir = async () => {
    if (!activeBundle) return;
    await saveGameSettings({ installDirOverride: null });
    addLog("Reset game install directory to Steam auto-detection.");
  };

  const handleBrowseCustomUevrDir = async () => {
    const picked = await open({
      directory: true,
      multiple: false,
      defaultPath: appSettings?.customUevrDir ?? undefined,
      title: "Select Custom UEVR Directory",
    });
    if (!picked || Array.isArray(picked)) return;
    try {
      await invoke("update_custom_uevr_dir", { customUevrDir: picked });
      addLog(`Custom UEVR directory set to: ${picked}`);
      await refreshState();
    } catch (e) {
      setErrorBanner(String(e));
    }
  };

  const handleClearCustomUevrDir = async () => {
    try {
      await invoke("update_custom_uevr_dir", { customUevrDir: null });
      addLog("Cleared custom UEVR directory.");
      await refreshState();
    } catch (e) {
      setErrorBanner(String(e));
    }
  };

  const handleLaunchVR = async () => {
    if (!activeBundle) return;
    if (!activeBundle.uevrReady || !activeBundle.modStatus.profileExists) return;
    setErrorBanner(null);

    setBusyLaunch(true);
    try {
      await invoke<number>("launch_game_vr", { gameId: activeBundle.game.id });
      await refreshState();
    } catch (e) {
      setErrorBanner(String(e));
      addLog(`Launch/Inject error: ${e}`);
    } finally {
      setBusyLaunch(false);
    }
  };

  const handleInjectRunning = async () => {
    if (!activeBundle) return;
    if (!activeBundle.uevrReady || !activeBundle.modStatus.profileExists) return;
    setErrorBanner(null);
    setBusyLaunch(true);
    try {
      await invoke<number>("inject_running_game", { gameId: activeBundle.game.id });
      await refreshState();
    } catch (e) {
      setErrorBanner(String(e));
      addLog(`Inject error: ${e}`);
    } finally {
      setBusyLaunch(false);
    }
  };

  const handleRestartAsAdmin = async () => {
    try {
      await invoke("restart_as_admin");
    } catch (e) {
      setErrorBanner(String(e));
    }
  };

  const handleOpenProfile = async (profileFolderName: string) => {
    try {
      await invoke("open_profile_folder", { profileFolderName });
    } catch (e) {
      setErrorBanner(String(e));
    }
  };

  const handleOpenAppData = async () => {
    try {
      await invoke("open_app_data_folder");
    } catch (e) {
      setErrorBanner(String(e));
    }
  };

  useEffect(() => {
    if (launcherReleases.length === 0) {
      setSelectedLauncherTag("");
      return;
    }
    if (!launcherReleases.some((r) => r.tag === selectedLauncherTag)) {
      const currentVer = launcherInfo?.version;
      const firstOther = launcherReleases.find((r) => r.version !== currentVer);
      setSelectedLauncherTag((firstOther ?? launcherReleases[0]).tag);
    }
  }, [launcherReleases, selectedLauncherTag, launcherInfo?.version]);

  const selectedLauncherRelease = useMemo(
    () => launcherReleases.find((r) => r.tag === selectedLauncherTag) ?? null,
    [launcherReleases, selectedLauncherTag]
  );

  const pendingUpdateVersion = availableUpdate
    ? availableUpdate.version
    : fallbackLatestRelease?.version ?? null;
  const pendingUpdateNotes = availableUpdate
    ? availableUpdate.body ?? ""
    : fallbackLatestRelease?.body ?? "";
  const pendingUpdateDate = availableUpdate
    ? availableUpdate.date ?? ""
    : fallbackLatestRelease?.publishedAt ?? "";

  const handleInstallSpecificLauncherRelease = async (rel: LauncherReleaseInfo) => {
    const isPortable = launcherInfo?.installMode === "portable";
    const downloadUrl = isPortable
      ? rel.portableUrl ?? rel.setupUrl
      : rel.setupUrl ?? rel.portableUrl;
    const assetName = isPortable
      ? rel.portableAssetName ?? rel.setupAssetName
      : rel.setupAssetName ?? rel.portableAssetName;
    const usePortableSwap = Boolean(isPortable && rel.portableUrl);

    if (!downloadUrl || !assetName) {
      setLauncherUpdateError(
        `Release ${rel.tag} does not have a compatible Windows asset to download.`
      );
      return;
    }

    setLauncherUpdateError(null);
    setConfirmRollbackTag(null);
    setInstallingLauncherUpdate(true);
    addLog(
      `Downloading VR Mod Launcher ${rel.tag} (${usePortableSwap ? "portable" : "installer"})...`
    );
    try {
      await invoke("install_launcher_release", {
        tag: rel.tag,
        downloadUrl,
        assetName,
        sha256sumsUrl: rel.sha256sumsUrl,
        usePortableSwap,
      });
    } catch (e) {
      setLauncherUpdateError(String(e));
      addLog(`Launcher version change failed: ${e}`);
      setInstallingLauncherUpdate(false);
      setDownloadProg(null);
    }
  };

  const handleInstallLatestLauncherUpdate = async () => {
    const isPortable = launcherInfo?.installMode === "portable";

    if (availableUpdate && !isPortable) {
      setLauncherUpdateError(null);
      setInstallingLauncherUpdate(true);
      addLog(`Downloading signed launcher update v${availableUpdate.version}...`);
      let downloaded = 0;
      let total: number | null = null;
      try {
        await availableUpdate.downloadAndInstall((event) => {
          if (event.event === "Started") {
            total = event.data.contentLength ?? null;
            downloaded = 0;
            setDownloadProg({
              id: "launcher:update",
              label: `VR Mod Launcher v${availableUpdate.version}`,
              downloaded: 0,
              total,
              stage: "downloading",
            });
          } else if (event.event === "Progress") {
            downloaded += event.data.chunkLength;
            setDownloadProg({
              id: "launcher:update",
              label: `VR Mod Launcher v${availableUpdate.version}`,
              downloaded,
              total,
              stage: "downloading",
            });
          } else if (event.event === "Finished") {
            setDownloadProg({
              id: "launcher:update",
              label: `VR Mod Launcher v${availableUpdate.version}`,
              downloaded: total ?? downloaded,
              total,
              stage: "extracting",
            });
          }
        });
        addLog(`Launcher v${availableUpdate.version} installed. Relaunching...`);
        await relaunch();
      } catch (e) {
        setLauncherUpdateError(String(e));
        addLog(`Launcher update failed: ${e}`);
        setInstallingLauncherUpdate(false);
        setDownloadProg(null);
      }
      return;
    }

    if (fallbackLatestRelease) {
      await handleInstallSpecificLauncherRelease(fallbackLatestRelease);
      return;
    }

    const releases =
      launcherReleases.length > 0 ? launcherReleases : await loadLauncherReleases();
    const target =
      (availableUpdate
        ? releases.find((r) => r.version === availableUpdate.version)
        : null) ??
      releases.find((r) => !r.prerelease) ??
      releases[0];
    if (target) {
      await handleInstallSpecificLauncherRelease(target);
    } else {
      setLauncherUpdateError("Could not locate a downloadable release asset on GitHub.");
    }
  };

  const handleToggleLauncherHistory = () => {
    const next = !showLauncherHistory;
    setShowLauncherHistory(next);
    setConfirmRollbackTag(null);
    if (next && launcherReleases.length === 0 && !loadingLauncherReleases) {
      loadLauncherReleases();
    }
  };

  const progressPct =
    downloadProg && downloadProg.total && downloadProg.total > 0
      ? Math.min(100, Math.round((downloadProg.downloaded / downloadProg.total) * 100))
      : null;

  // Derived launch readiness for activeBundle
  const launchState = useMemo(() => {
    if (!activeBundle) {
      return {
        canProceed: false,
        isRunningUninjected: false,
        showSetupBtn: false,
        canOneClickSetup: false,
        setupBtnLabel: "DOWNLOAD SETUP",
        showUpdateBtn: false,
        missingHint: null as string | null,
      };
    }
    const hasGamePath = Boolean(activeBundle.effectiveInstallDir);
    const hasUevr = activeBundle.uevrReady;
    const hasMod = activeBundle.modStatus.profileExists;
    const isRunningUninjected =
      activeBundle.processRunning && !activeBundle.processInjected;

    const needsUevr = !hasUevr;
    const needsMod = !hasMod;
    const canDownloadUevr = Boolean(recommendedUevrRelease?.downloadUrl);
    const canDownloadMod = Boolean(recommendedModRelease?.downloadUrl);
    const canOneClickSetup =
      (needsUevr && canDownloadUevr) || (needsMod && canDownloadMod);
    const showSetupBtn = !activeBundle.game.disabled && (needsUevr || needsMod);

    let setupBtnLabel = "DOWNLOAD SETUP";
    if (busyInstall) {
      setupBtnLabel = "DOWNLOADING...";
    } else if ((loadingUevr || loadingMods) && !canOneClickSetup) {
      setupBtnLabel = "CHECKING...";
    } else if (needsUevr && needsMod && canDownloadUevr && canDownloadMod) {
      setupBtnLabel = "DOWNLOAD SETUP";
    } else if (needsUevr && canDownloadUevr) {
      setupBtnLabel = "DOWNLOAD UEVR";
    } else if (needsMod && canDownloadMod) {
      setupBtnLabel = "DOWNLOAD MOD";
    }

    const missing: string[] = [];
    if (!isRunningUninjected && !hasGamePath) missing.push("GAME PATH");
    if (!hasUevr) missing.push("UEVR RUNTIME");
    if (!hasMod) missing.push("VR MOD PROFILE");

    const canProceed = !activeBundle.game.disabled && missing.length === 0;
    const missingHint =
      !activeBundle.game.disabled && missing.length > 0
        ? `REQUIRES ${missing.join(" + ")}`
        : null;

    const showUpdateBtn =
      !activeBundle.game.disabled &&
      !showSetupBtn &&
      Boolean(activeModUpdate?.updateAvailable && activeModUpdate.latestRelease);

    return {
      canProceed,
      isRunningUninjected,
      showSetupBtn,
      canOneClickSetup,
      setupBtnLabel,
      showUpdateBtn,
      missingHint,
    };
  }, [
    activeBundle,
    recommendedUevrRelease,
    recommendedModRelease,
    busyInstall,
    loadingUevr,
    loadingMods,
    activeModUpdate,
  ]);

  const hudOn = perfStatus?.settings.enabled ?? false;
  const hudLive = perfStatus?.telemetry.active ?? false;
  const layerRegistered = perfStatus?.layerEnabledInRegistry ?? false;
  const activeStageIndex = Math.max(
    1,
    bundles.findIndex((b) => b.game.id === activeBundle?.game.id) + 1
  );
  const detectedSteamCount = bundles.filter((b) => Boolean(b.detectedInstallDir)).length;

  const activeArt = activeBundle ? getGameVisual(activeBundle.game.id) : null;
  const currentHudDisplayMode: HudDisplayMode =
    perfStatus?.settings.displayMode ??
    (perfStatus?.settings.compactMode ? "compact" : "full");
  const currentHudAnchor: HudAnchor = perfStatus?.settings.anchor ?? "head";

  return (
    <div className="app-shell">
      {/* =====================================================================
          1. INTEGRATED TOP TELEMETRY BAR (36px)
          ===================================================================== */}
      <header className="telemetry-bar">
        <button
          type="button"
          className="telemetry-brand"
          onClick={() => setActiveScreen("library")}
        >
          <span className="brand-mark">
            <span className="brand-mark-dot" />
          </span>
          <span className="telemetry-brand-title">VR MOD LAUNCHER</span>
          <span className="telemetry-brand-ver">
            // v{launcherInfo?.version ?? "0.1.9"}
          </span>
        </button>

        <div className="telemetry-cells">
          {pendingUpdateVersion && (
            <button
              type="button"
              className="telemetry-cell"
              onClick={() => {
                setSettingsTab("updates");
                setActiveScreen("settings");
              }}
              title={`Launcher v${pendingUpdateVersion} is available — click to update`}
            >
              <span className="led-square led-signal animate-led" />
              <span className="telemetry-cell-val signal">
                UPDATE v{pendingUpdateVersion}
              </span>
            </button>
          )}

          {/* Perf HUD Toggle Cell */}
          <button
            type="button"
            className="telemetry-cell"
            disabled={busyPerfToggle}
            onClick={() => updatePerfSettings({ enabled: !hudOn })}
            title={
              hudOn
                ? !hudLive && uevrConn.connected
                  ? "OpenXR Performance HUD is ON, but the layer wasn't loaded when this game booted — restart the game (OpenXR) to show it"
                  : "OpenXR Performance HUD is ON — click to hide (or press Ctrl+F11 in-game)"
                : hudLive
                ? "OpenXR Performance HUD is hidden (layer in standby) — click to show live in headset"
                : "OpenXR Performance HUD is OFF — click to enable in-headset FPS/frametime HUD"
            }
          >
            <span className={`led-square ${hudOn ? "led-phosphor" : "led-off"}`} />
            <span className="telemetry-cell-label">PERF HUD:</span>
            <span className={`telemetry-cell-val ${hudOn ? "phosphor" : ""}`}>
              {hudLive && hudOn
                ? `${perfStatus!.telemetry.fps.toFixed(0)} FPS • ${perfStatus!.telemetry.frameMs.toFixed(1)}MS`
                : hudOn
                ? "ON"
                : "OFF"}
            </span>
          </button>

          {/* OpenXR Layer Status Cell */}
          <button
            type="button"
            className="telemetry-cell"
            onClick={() => {
              setSettingsTab("hud");
              setActiveScreen("settings");
            }}
            title="OpenXR Performance Layer Settings"
          >
            <span
              className={`led-square ${
                hudLive || layerRegistered ? "led-phosphor" : "led-off"
              }`}
            />
            <span className="telemetry-cell-label">OPENXR:</span>
            <span
              className={`telemetry-cell-val ${
                hudLive || layerRegistered ? "phosphor" : "muted"
              }`}
            >
              {hudLive && hudOn
                ? `LIVE (${perfStatus!.telemetry.graphicsApi})`
                : hudLive
                ? `STANDBY (${perfStatus!.telemetry.graphicsApi})`
                : layerRegistered
                ? "READY"
                : "UNREGISTERED"}
            </span>
          </button>

          {/* UEVR Status Cell */}
          <button
            type="button"
            className="telemetry-cell"
            onClick={() => {
              if (activeBundle && !activeBundle.game.disabled) {
                setActiveScreen("config");
              }
            }}
            title={
              uevrConn.connected
                ? `Connected to PID ${uevrConn.pid}`
                : anyUevrReady
                ? "UEVR runtime installed and ready"
                : "Download a UEVR build from any game configuration page"
            }
          >
            <span
              className={`led-square ${
                uevrConn.connected
                  ? "led-phosphor animate-led"
                  : anyUevrReady
                  ? "led-phosphor"
                  : "led-off"
              }`}
            />
            <span className="telemetry-cell-label">UEVR:</span>
            <span
              className={`telemetry-cell-val ${
                uevrConn.connected || anyUevrReady ? "phosphor" : "muted"
              }`}
            >
              {uevrConn.connected
                ? `ACTIVE (${uevrConn.pid})`
                : anyUevrReady
                ? "READY"
                : "IDLE"}
            </span>
          </button>
        </div>
      </header>

      {/* =====================================================================
          MAIN SHELL: LEFT ICON RAIL + ACTIVE WORKSPACE
          ===================================================================== */}
      <div className="shell-body">
        {/* 2. Compact Left Icon Rail (56px) */}
        <aside className="icon-rail" aria-label="Primary navigation">
          <div className="rail-group">
            {/* 01 // Library */}
            <button
              type="button"
              className={`rail-btn ${activeScreen === "library" ? "active" : ""}`}
              onClick={() => setActiveScreen("library")}
              aria-label="Library"
            >
              <svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6">
                <rect x="3" y="3" width="7" height="7" />
                <rect x="14" y="3" width="7" height="7" />
                <rect x="3" y="14" width="7" height="7" />
                <rect x="14" y="14" width="7" height="7" />
              </svg>
              <span className="rail-tooltip">01 // Library</span>
            </button>

            {/* 02 // Configure Active Game */}
            <button
              type="button"
              className={`rail-btn ${activeScreen === "config" ? "active" : ""}`}
              onClick={() => openConfigForGame()}
              aria-label="Configure Game"
            >
              <svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6">
                <line x1="4" y1="7" x2="20" y2="7" />
                <rect x="8" y="4.5" width="4" height="5" fill="#161614" />
                <line x1="4" y1="17" x2="20" y2="17" />
                <rect x="13" y="14.5" width="4" height="5" fill="#161614" />
              </svg>
              <span className="rail-tooltip">02 // Configure Game</span>
            </button>

            {/* 03 // HUD & Settings */}
            <button
              type="button"
              className={`rail-btn ${activeScreen === "settings" ? "active" : ""}`}
              onClick={() => setActiveScreen("settings")}
              aria-label="HUD and Settings"
            >
              <svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6">
                <circle cx="12" cy="12" r="7" />
                <line x1="12" y1="2" x2="12" y2="6" />
                <line x1="12" y1="18" x2="12" y2="22" />
                <line x1="2" y1="12" x2="6" y2="12" />
                <line x1="18" y1="12" x2="22" y2="12" />
                <circle cx="12" cy="12" r="1.5" fill="currentColor" />
              </svg>
              <span className="rail-tooltip">03 // HUD &amp; Settings</span>
            </button>
          </div>

          <div className="rail-group rail-group-bottom">
            {/* Run as Admin */}
            <button
              type="button"
              className={`rail-btn ${isAdmin ? "rail-admin-active" : ""}`}
              onClick={() => {
                if (!isAdmin) handleRestartAsAdmin();
              }}
              aria-label={isAdmin ? "Running as Administrator" : "Restart as Administrator"}
            >
              <Shield size={16} strokeWidth={1.7} />
              {isAdmin && <span className="rail-admin-dot" />}
              <span className="rail-tooltip">
                {isAdmin ? "Admin Privileges: ON" : "Restart as Admin"}
              </span>
            </button>

            {/* Add Game (Open AppData games.json) */}
            <button
              type="button"
              className="rail-btn rail-add"
              onClick={handleOpenAppData}
              aria-label="Add Game via AppData Catalog"
            >
              <Plus size={18} strokeWidth={1.8} />
              <span className="rail-tooltip">+ Add Game (AppData)</span>
            </button>
          </div>
        </aside>

        {/* ===================================================================
            MAIN CONTENT VIEWPORT
            =================================================================== */}
        <main className="main-viewport">
          {/* =================================================================
              SCREEN 1: LIBRARY (SPLIT-STAGE COMMAND VIEW)
              ================================================================= */}
          {activeScreen === "library" && (
            <section className="library-split">
              {/* Left Index Panel (300px) */}
              <div className="library-index">
                <div className="library-index-head">
                  <div className="library-index-meta">
                    <span className="tech-label">
                      INSTALLED TITLES // {String(bundles.length).padStart(2, "0")}
                    </span>
                    <span className="mono text-muted" style={{ fontSize: 10 }}>
                      [↑/↓]
                    </span>
                  </div>
                  <div className="library-search-wrap">
                    <Search size={13} className="library-search-icon" />
                    <input
                      type="text"
                      value={libraryQuery}
                      onChange={(e) => setLibraryQuery(e.target.value)}
                      placeholder="FILTER LIBRARY..."
                      className="hw-input library-search-input"
                    />
                  </div>
                </div>

                <div className="library-list">
                  {filteredBundles.map((b) => {
                    const art = getGameVisual(b.game.id);
                    const isSelected = b.game.id === activeBundle?.game.id;
                    const isDisabled = Boolean(b.game.disabled);
                    const tileModInfo = getModUpdateInfo(
                      b.modStatus,
                      modReleasesByGame[b.game.id] ?? []
                    );

                    const ledClass = isDisabled
                      ? "led-off"
                      : b.processInjected
                      ? "led-phosphor animate-led"
                      : tileModInfo.updateAvailable
                      ? "led-amber"
                      : b.modStatus.profileExists && b.uevrReady
                      ? "led-phosphor"
                      : "led-off";

                    const statusSummary = isDisabled
                      ? "COMING SOON"
                      : b.processInjected
                      ? "VR ACTIVE"
                      : b.processRunning
                      ? "RUNNING"
                      : tileModInfo.updateAvailable && tileModInfo.latestRelease
                      ? `UPDATE ${tileModInfo.latestRelease.tag}`
                      : tileModInfo.installedVersion
                      ? tileModInfo.installedVersion
                      : "MOD NOT INSTALLED";

                    return (
                      <button
                        key={b.game.id}
                        type="button"
                        onClick={() => setSelectedGameId(b.game.id)}
                        onDoubleClick={() => {
                          if (!isDisabled) openConfigForGame(b.game.id);
                        }}
                        className={`library-item ${isSelected ? "active" : ""} ${
                          isDisabled ? "disabled" : ""
                        }`}
                      >
                        <div className="library-thumb">
                          {art && (
                            <img src={art.cover} alt={b.game.name} draggable={false} />
                          )}
                        </div>
                        <div className="library-item-body">
                          <div className="library-item-title">{b.game.name}</div>
                          <div className="library-item-sub">
                            <span className={`led-square ${ledClass}`} />
                            <span
                              className={
                                tileModInfo.updateAvailable
                                  ? "text-amber"
                                  : b.processInjected
                                  ? "text-phosphor"
                                  : ""
                              }
                            >
                              {statusSummary}
                            </span>
                            {!isDisabled && (
                              <>
                                <span>•</span>
                                <span>
                                  {(
                                    b.settings.selectedRuntime ??
                                    b.game.defaultRuntime ??
                                    "openxr"
                                  ).toUpperCase()}
                                </span>
                              </>
                            )}
                          </div>
                        </div>
                      </button>
                    );
                  })}
                </div>

                <div className="library-index-foot">
                  <span className="text-muted">STEAM LIBRARY SYNC</span>
                  <span className="text-phosphor">
                    {detectedSteamCount > 0 ? `${detectedSteamCount} DETECTED` : "ACTIVE"}
                  </span>
                </div>
              </div>

              {/* Right Hero Stage */}
              {activeBundle && (
                <div
                  className={`hero-stage ${
                    activeBundle.game.disabled ? "is-disabled" : ""
                  }`}
                >
                  {/* Real Game Artwork Layer */}
                  <div className="hero-art-layer">
                    {activeArt && (
                      <img
                        src={activeArt.cover}
                        alt={activeBundle.game.name}
                        className="hero-art-img"
                        style={{ objectPosition: activeArt.bannerPosition }}
                        draggable={false}
                      />
                    )}
                    <div className="hero-art-vignette" />
                  </div>

                  {/* Optical Viewfinder Grid, Film Grain, Corner Brackets */}
                  <div className="optical-grid" />
                  <div className="film-grain" />
                  <div className="vf-bracket vf-tl" />
                  <div className="vf-bracket vf-tr" />

                  {/* Top Optical Metadata Bar */}
                  <div className="hero-top-bar">
                    <div className="stamp">
                      OPTICAL STAGE // {String(activeStageIndex).padStart(2, "0")}
                    </div>

                    <div className="hero-top-stamps">
                      {activeBundle.game.disabled ? (
                        <div className="stamp stamp-muted">STATUS // COMING SOON</div>
                      ) : (
                        <>
                          <div className="stamp">
                            PROFILE //{" "}
                            {activeBundle.modStatus.profileExists
                              ? activeBundle.modStatus.installedVersion ?? "INSTALLED"
                              : "NOT INSTALLED"}
                          </div>
                          {activeModUpdate?.updateAvailable && activeModUpdate.latestRelease && (
                            <div className="stamp stamp-amber">
                              <span className="led-square led-amber" />
                              UPDATE AVAILABLE // {activeModUpdate.latestRelease.tag}
                            </div>
                          )}
                          {activeBundle.processInjected && (
                            <div className="stamp stamp-phosphor">
                              <span className="led-square led-phosphor animate-led" />
                              VR ACTIVE // PID {activeBundle.processPid}
                            </div>
                          )}
                          {activeBundle.processRunning && !activeBundle.processInjected && (
                            <div className="stamp stamp-amber">
                              <span className="led-square led-amber" />
                              PROCESS RUNNING (UNINJECTED)
                            </div>
                          )}
                          <div
                            className={`stamp ${
                              activeBundle.effectiveInstallDir
                                ? "stamp-phosphor"
                                : "stamp-amber"
                            }`}
                          >
                            <span
                              className={`led-square ${
                                activeBundle.effectiveInstallDir
                                  ? "led-phosphor"
                                  : "led-amber"
                              }`}
                            />
                            {activeBundle.settings.installDirOverride
                              ? "CUSTOM GAME PATH"
                              : activeBundle.detectedInstallDir
                              ? "STEAM AUTO-DETECTED"
                              : "PATH REQUIRED"}
                          </div>
                        </>
                      )}
                    </div>
                  </div>

                  {/* Overlay Alerts / Progress */}
                  {(errorBanner || downloadProg) && (
                    <div className="hero-overlay-banners">
                      {errorBanner && (
                        <div className="hw-alert hw-alert-error">
                          <AlertTriangle size={15} style={{ flexShrink: 0 }} />
                          <span style={{ flex: 1 }}>{errorBanner}</span>
                          <button
                            type="button"
                            className="hw-btn hw-btn-sm"
                            onClick={() => setErrorBanner(null)}
                          >
                            DISMISS
                          </button>
                        </div>
                      )}
                      {downloadProg && (
                        <div className="hw-progress-wrap">
                          <div className="hw-progress-head">
                            <span>
                              {downloadProg.stage === "downloading" &&
                                `DOWNLOADING ${downloadProg.label}...`}
                              {downloadProg.stage === "verifying" &&
                                `VERIFYING SHA-256 // ${downloadProg.label}...`}
                              {downloadProg.stage === "extracting" &&
                                `EXTRACTING ${downloadProg.label}...`}
                            </span>
                            <span className="text-phosphor">
                              {downloadProg.total
                                ? `${formatBytes(downloadProg.downloaded)} / ${formatBytes(
                                    downloadProg.total
                                  )} (${progressPct}%)`
                                : downloadProg.stage.toUpperCase()}
                            </span>
                          </div>
                          <div className="hw-progress-track">
                            <div
                              className="hw-progress-fill"
                              style={{ width: `${progressPct ?? 100}%` }}
                            />
                          </div>
                        </div>
                      )}
                    </div>
                  )}

                  {/* Lower-Third Action Bar */}
                  <div className="hero-lower">
                    <div className="hero-lower-row">
                      <div className="hero-title-block">
                        <div className="hero-telemetry-strip">
                          <span
                            className={`led-square ${
                              activeBundle.game.disabled ? "led-off" : "led-phosphor"
                            }`}
                          />
                          <span>
                            {activeBundle.game.subtitle.toUpperCase()} //{" "}
                            {selectedRuntime.toUpperCase()}{" "}
                            {activeBundle.uevrReady ? "READY" : "SETUP REQUIRED"}
                          </span>
                        </div>
                        <h1 className="hero-title">{activeBundle.game.name}</h1>
                        {activeBundle.game.notes && (
                          <p className="hero-desc">{activeBundle.game.notes}</p>
                        )}
                      </div>

                      <div className="hero-actions-col">
                        <div className="hero-actions">
                          {launchState.showSetupBtn && (
                            <button
                              type="button"
                              className="hw-btn hw-btn-phosphor machined"
                              style={{ padding: "12px 18px" }}
                              disabled={
                                busyInstall ||
                                busyLaunch ||
                                !launchState.canOneClickSetup
                              }
                              onClick={handleDownloadRecommendedSetup}
                            >
                              <Download size={14} />
                              {launchState.setupBtnLabel}
                            </button>
                          )}

                          {launchState.showUpdateBtn && activeModUpdate?.latestRelease && (
                            <button
                              type="button"
                              className="hw-btn hw-btn-amber machined"
                              style={{ padding: "12px 18px" }}
                              disabled={busyInstall || busyLaunch}
                              onClick={() =>
                                handleInstallModRelease(activeModUpdate.latestRelease)
                              }
                            >
                              <ArrowUpCircle size={14} />
                              {busyInstall
                                ? "UPDATING..."
                                : `UPDATE ${activeModUpdate.latestRelease.tag}`}
                            </button>
                          )}

                          {activeBundle.game.disabled ? (
                            <button
                              type="button"
                              className="signal-btn machined"
                              disabled
                            >
                              COMING SOON
                            </button>
                          ) : launchState.isRunningUninjected ? (
                            <button
                              type="button"
                              className={`signal-btn machined ${
                                busyLaunch ? "launching" : ""
                              }`}
                              disabled={
                                busyLaunch || busyInstall || !launchState.canProceed
                              }
                              onClick={handleInjectRunning}
                            >
                              <Play size={14} fill="currentColor" />
                              {busyLaunch ? "INJECTING..." : "INJECT UEVR"}
                            </button>
                          ) : (
                            <button
                              type="button"
                              className={`signal-btn machined ${
                                busyLaunch ? "launching" : ""
                              }`}
                              disabled={
                                busyLaunch || busyInstall || !launchState.canProceed
                              }
                              onClick={handleLaunchVR}
                            >
                              <Play size={14} fill="currentColor" />
                              {busyLaunch ? "LAUNCHING..." : "LAUNCH IN VR"}
                            </button>
                          )}

                          {!activeBundle.game.disabled && (
                            <button
                              type="button"
                              className="hw-btn machined"
                              style={{ padding: "12px 18px" }}
                              onClick={() => openConfigForGame(activeBundle.game.id)}
                            >
                              CONFIGURE
                            </button>
                          )}
                        </div>

                        {launchState.missingHint && (
                          <span className="hero-hint">{launchState.missingHint}</span>
                        )}
                      </div>
                    </div>
                  </div>
                </div>
              )}
            </section>
          )}

          {/* =================================================================
              SCREEN 2: GAME CONFIGURATION (70 / 30 ASYMMETRIC WORKBENCH)
              ================================================================= */}
          {activeScreen === "config" && activeBundle && (
            <section className="config-screen">
              {/* Top Context Bar */}
              <div className="sub-topbar">
                <div className="breadcrumb">
                  <button
                    type="button"
                    className="breadcrumb-back"
                    onClick={() => setActiveScreen("library")}
                  >
                    <span>←</span> LIBRARY
                  </button>
                  <span className="breadcrumb-sep">/</span>
                  <span className="breadcrumb-title">{activeBundle.game.name}</span>
                  <span className="tech-label">// CONFIGURATION</span>
                </div>
                <div className="wb-inline-row">
                  <span className="tech-label">TARGET:</span>
                  <span className="stamp">{activeBundle.game.targetProcessName}</span>
                </div>
              </div>

              <div className="config-split">
                {/* Left Workbench (70%, Scrollable, Hairline-Separated) */}
                <div className="config-workbench">
                  {errorBanner && (
                    <div className="hw-alert hw-alert-error">
                      <AlertTriangle size={15} style={{ flexShrink: 0 }} />
                      <span style={{ flex: 1 }}>{errorBanner}</span>
                      <button
                        type="button"
                        className="hw-btn hw-btn-sm"
                        onClick={() => setErrorBanner(null)}
                      >
                        DISMISS
                      </button>
                    </div>
                  )}

                  {downloadProg && (
                    <div className="hw-progress-wrap">
                      <div className="hw-progress-head">
                        <span>
                          {downloadProg.stage === "downloading" &&
                            `DOWNLOADING ${downloadProg.label}...`}
                          {downloadProg.stage === "verifying" &&
                            `VERIFYING SHA-256 // ${downloadProg.label}...`}
                          {downloadProg.stage === "extracting" &&
                            `EXTRACTING ${downloadProg.label}...`}
                        </span>
                        <span className="text-phosphor">
                          {downloadProg.total
                            ? `${formatBytes(downloadProg.downloaded)} / ${formatBytes(
                                downloadProg.total
                              )} (${progressPct}%)`
                            : downloadProg.stage.toUpperCase()}
                        </span>
                      </div>
                      <div className="hw-progress-track">
                        <div
                          className="hw-progress-fill"
                          style={{ width: `${progressPct ?? 100}%` }}
                        />
                      </div>
                    </div>
                  )}

                  {activeModUpdate?.updateAvailable &&
                    activeModUpdate.latestRelease &&
                    !downloadProg && (
                      <div className="hw-alert hw-alert-amber">
                        <ArrowUpCircle size={16} style={{ flexShrink: 0 }} />
                        <div style={{ flex: 1 }}>
                          <div className="mono" style={{ fontWeight: 600 }}>
                            MOD UPDATE AVAILABLE: {activeModUpdate.installedVersion} →{" "}
                            {activeModUpdate.latestRelease.tag}
                          </div>
                          <div className="text-muted" style={{ fontSize: 11, marginTop: 2 }}>
                            {formatShortDate(activeModUpdate.latestRelease.publishedAt) &&
                              `${formatShortDate(activeModUpdate.latestRelease.publishedAt)} • `}
                            {formatBytes(activeModUpdate.latestRelease.sizeBytes)} • Clean replace
                            preserves saved user settings.
                          </div>
                        </div>
                        <button
                          type="button"
                          className="hw-btn hw-btn-amber"
                          disabled={busyInstall || busyLaunch}
                          onClick={() => handleInstallModRelease(activeModUpdate.latestRelease)}
                        >
                          <Download size={13} />
                          {busyInstall
                            ? "UPDATING..."
                            : `UPDATE ${activeModUpdate.latestRelease.tag}`}
                        </button>
                      </div>
                    )}

                  {launchStatus && !downloadProg && (
                    <div className="hw-alert hw-alert-phosphor">
                      <Gamepad2 size={14} style={{ flexShrink: 0 }} />
                      <span className="mono" style={{ fontSize: 11 }}>
                        {launchStatus.message}
                      </span>
                    </div>
                  )}

                  {/* 01 // UEVR & RUNTIME */}
                  <div className="wb-section">
                    <div className="wb-section-head">
                      <h2 className="tech-label tech-label-bright">01 // UEVR &amp; RUNTIME</h2>
                      <div className="wb-section-head-right">
                        {activeBundle.uevrReady ? (
                          <span className="mono text-phosphor" style={{ fontSize: 10, display: "flex", alignItems: "center", gap: 6 }}>
                            <span className="led-square led-phosphor" /> INJECTOR READY
                          </span>
                        ) : selectedUevrRelease?.installed ? (
                          <span className="mono text-danger" style={{ fontSize: 10, display: "flex", alignItems: "center", gap: 6 }}>
                            <span className="led-square led-danger" /> DLLS MISSING
                          </span>
                        ) : (
                          <span className="mono text-amber" style={{ fontSize: 10, display: "flex", alignItems: "center", gap: 6 }}>
                            <span className="led-square led-amber" /> NOT DOWNLOADED
                          </span>
                        )}
                        <button
                          type="button"
                          className="hw-btn hw-btn-sm hw-btn-icon"
                          title="Refresh UEVR Releases"
                          onClick={loadUevrList}
                          disabled={loadingUevr}
                        >
                          <RefreshCw size={12} />
                        </button>
                      </div>
                    </div>

                    <div className="wb-row wb-row-center">
                      <div>
                        <div className="wb-field-label">XR Runtime</div>
                        <div className="wb-field-sub">Active VR API backend</div>
                      </div>
                      <div className="wb-inline-row">
                        <div className="seg-group">
                          <button
                            type="button"
                            className={`seg-btn ${selectedRuntime === "openxr" ? "active" : ""}`}
                            onClick={() => saveGameSettings({ selectedRuntime: "openxr" })}
                          >
                            OpenXR
                          </button>
                          <button
                            type="button"
                            className={`seg-btn ${selectedRuntime === "openvr" ? "active" : ""}`}
                            onClick={() => saveGameSettings({ selectedRuntime: "openvr" })}
                          >
                            OpenVR (SteamVR)
                          </button>
                        </div>
                        <span className="tech-label" style={{ fontSize: 10 }}>
                          RECOMMENDED: {activeBundle.game.defaultRuntime.toUpperCase()}
                        </span>
                      </div>
                    </div>

                    <div className="wb-row">
                      <div style={{ paddingTop: 4 }}>
                        <div className="wb-field-label">Active Build</div>
                        <div className="wb-field-sub">UEVR injector binary</div>
                      </div>
                      <div className="wb-control-stack">
                        <div className="wb-terminal-readout">
                          {isUsingRecommendedUevr ? (
                            <>
                              ★ RECOMMENDED •{" "}
                              {activeBundle.game.recommendedUevrLabel ??
                                recommendedUevrRelease?.displayName ??
                                "Default"}
                            </>
                          ) : (
                            <>
                              {formatUevrSource(
                                selectedUevrRelease?.source ??
                                  inferUevrSource(selectedUevrTag)
                              )}{" "}
                              • {selectedUevrRelease?.displayName ?? selectedUevrTag}
                            </>
                          )}
                        </div>

                        {uevrError && (
                          <div className="mono text-amber" style={{ fontSize: 11 }}>
                            {uevrError}
                          </div>
                        )}

                        <div className="wb-inline-row">
                          {isUsingRecommendedUevr &&
                            recommendedUevrRelease &&
                            !recommendedUevrRelease.dllsHealthy && (
                              <button
                                type="button"
                                className="hw-btn hw-btn-phosphor"
                                disabled={busyInstall || !recommendedUevrRelease.downloadUrl}
                                onClick={() =>
                                  handleInstallUevr(recommendedUevrRelease, true)
                                }
                              >
                                <Download size={13} />
                                DOWNLOAD RECOMMENDED ({formatBytes(recommendedUevrRelease.sizeBytes)})
                              </button>
                            )}
                          {!isUsingRecommendedUevr && (
                            <button
                              type="button"
                              className="hw-btn"
                              disabled={busyInstall}
                              onClick={handleUseRecommendedUevr}
                            >
                              USE RECOMMENDED
                            </button>
                          )}
                          <button
                            type="button"
                            className="hw-btn"
                            onClick={() => setShowCustomUevr((v) => !v)}
                          >
                            CHOOSE VERSION
                            {showCustomUevr ? <ChevronUp size={13} /> : <ChevronDown size={13} />}
                          </button>
                        </div>

                        {showCustomUevr && (
                          <div className="wb-drawer">
                            <div className="wb-row wb-row-center" style={{ gridTemplateColumns: "120px 1fr" }}>
                              <span className="tech-label">UEVR FORK</span>
                              <div className="seg-group">
                                <button
                                  type="button"
                                  className={`seg-btn ${uevrFork === "praydog" ? "active" : ""}`}
                                  onClick={() => handleForkChange("praydog")}
                                >
                                  Praydog (Official)
                                </button>
                                <button
                                  type="button"
                                  className={`seg-btn ${uevrFork === "joeyhodge" ? "active" : ""}`}
                                  onClick={() => handleForkChange("joeyhodge")}
                                >
                                  Joey Hodge Fork
                                </button>
                              </div>
                            </div>

                            <div className="wb-row wb-row-center" style={{ gridTemplateColumns: "120px 1fr" }}>
                              <span className="tech-label">RELEASE</span>
                              <select
                                className="hw-select"
                                value={selectedUevrTag}
                                onChange={(e) =>
                                  saveGameSettings({ selectedUevrTag: e.target.value })
                                }
                              >
                                {forkUevrReleases.length === 0 && (
                                  <option value="">
                                    {loadingUevr
                                      ? "Loading UEVR builds..."
                                      : "No releases loaded for this fork"}
                                  </option>
                                )}
                                {forkUevrReleases.map((u) => {
                                  const isRec = u.tag === activeBundle.game.recommendedUevrTag;
                                  return (
                                    <option key={u.tag} value={u.tag}>
                                      {u.installed ? "✓ " : ""}
                                      {u.displayName}
                                      {isRec ? " ★ Recommended" : ""}
                                    </option>
                                  );
                                })}
                              </select>
                            </div>

                            {selectedUevrRelease && (
                              <div className="wb-inline-row">
                                <button
                                  type="button"
                                  className={`hw-btn ${
                                    selectedUevrRelease.dllsHealthy ? "" : "hw-btn-phosphor"
                                  }`}
                                  disabled={busyInstall || !selectedUevrRelease.downloadUrl}
                                  onClick={() => handleInstallUevr(selectedUevrRelease, false)}
                                >
                                  <Download size={13} />
                                  {selectedUevrRelease.dllsHealthy
                                    ? "REINSTALL SELECTED"
                                    : `DOWNLOAD SELECTED (${formatBytes(
                                        selectedUevrRelease.sizeBytes
                                      )})`}
                                </button>
                              </div>
                            )}
                          </div>
                        )}
                      </div>
                    </div>
                  </div>

                  {/* 02 // VR MOD PROFILE */}
                  <div className="wb-section">
                    <div className="wb-section-head">
                      <h2 className="tech-label tech-label-bright">02 // VR MOD PROFILE</h2>
                      <div className="wb-section-head-right">
                        {activeModUpdate?.updateAvailable ? (
                          <span className="mono text-amber" style={{ fontSize: 11 }}>
                            [ UPDATE AVAILABLE ]
                          </span>
                        ) : activeModUpdate?.status === "up_to_date" ? (
                          <span className="mono text-phosphor" style={{ fontSize: 11 }}>
                            [ UP TO DATE ]
                          </span>
                        ) : activeBundle.modStatus.profileExists ? (
                          <span className="mono text-phosphor" style={{ fontSize: 11 }}>
                            [ INSTALLED ]
                          </span>
                        ) : (
                          <span className="mono text-amber" style={{ fontSize: 11 }}>
                            [ NOT INSTALLED ]
                          </span>
                        )}
                        {activeBundle.game.modGithubRepo && (
                          <button
                            type="button"
                            className="hw-btn hw-btn-sm hw-btn-icon"
                            title="Check for Mod Updates"
                            onClick={() =>
                              loadModList(activeBundle.game.id, activeBundle.game.modGithubRepo)
                            }
                            disabled={loadingMods}
                          >
                            <RefreshCw size={12} />
                          </button>
                        )}
                      </div>
                    </div>

                    <div className="wb-row wb-row-center">
                      <div className="wb-field-label">Installed Version</div>
                      <div className="wb-inline-row">
                        <span
                          className={`stamp ${
                            activeBundle.modStatus.profileExists
                              ? activeModUpdate?.updateAvailable
                                ? "stamp-amber"
                                : "stamp-phosphor"
                              : "stamp-amber"
                          }`}
                        >
                          [ {activeBundle.modStatus.profileExists
                            ? activeBundle.modStatus.installedVersion ?? "INSTALLED"
                            : "NOT INSTALLED"} ]
                        </span>
                        {activeBundle.modStatus.source === "local" && (
                          <span className="stamp stamp-muted">LOCAL .ZIP</span>
                        )}
                        {activeBundle.modStatus.source === "existing" && (
                          <span className="stamp stamp-muted">MANUAL</span>
                        )}
                        {recommendedModRelease ? (
                          <span className="mono text-muted" style={{ fontSize: 11 }}>
                            LATEST: {recommendedModRelease.tag} •{" "}
                            {formatBytes(recommendedModRelease.sizeBytes)}
                            {formatShortDate(recommendedModRelease.publishedAt)
                              ? ` • ${formatShortDate(recommendedModRelease.publishedAt)}`
                              : ""}
                          </span>
                        ) : (
                          <span className="mono text-muted" style={{ fontSize: 11 }}>
                            {loadingMods
                              ? "CHECKING GITHUB RELEASES..."
                              : modError
                              ? `RELEASE ERROR: ${modError}`
                              : "NO GITHUB RELEASE PUBLISHED YET"}
                          </span>
                        )}
                      </div>
                    </div>

                    <div className="wb-row">
                      <div className="wb-field-label">Profile Actions</div>
                      <div className="wb-control-stack">
                        <div className="wb-inline-row">
                          {recommendedModRelease &&
                            (!activeBundle.modStatus.profileExists ||
                              activeModUpdate?.updateAvailable) && (
                              <button
                                type="button"
                                className="hw-btn hw-btn-phosphor"
                                disabled={busyInstall}
                                onClick={() => handleInstallModRelease(recommendedModRelease)}
                              >
                                {activeBundle.modStatus.profileExists ? (
                                  <ArrowUpCircle size={13} />
                                ) : (
                                  <Download size={13} />
                                )}
                                {activeBundle.modStatus.profileExists
                                  ? `UPDATE TO ${recommendedModRelease.tag}`
                                  : `DOWNLOAD ${recommendedModRelease.tag}`}
                              </button>
                            )}
                          {!recommendedModRelease && (
                            <button
                              type="button"
                              className="hw-btn hw-btn-phosphor"
                              disabled={busyInstall}
                              onClick={() => handleImportLocalModZip(activeBundle)}
                            >
                              <Upload size={13} /> IMPORT LOCAL .ZIP
                            </button>
                          )}
                          <button
                            type="button"
                            className="hw-btn"
                            onClick={() =>
                              handleOpenProfile(activeBundle.game.profileFolderName)
                            }
                          >
                            <FolderOpen size={13} /> PROFILE FOLDER
                          </button>
                          {modReleases.length > 0 && (
                            <button
                              type="button"
                              className="hw-btn"
                              onClick={() => setShowCustomMod((v) => !v)}
                            >
                              OTHER VERSIONS
                              {showCustomMod ? <ChevronUp size={13} /> : <ChevronDown size={13} />}
                            </button>
                          )}
                        </div>

                        <div className="wb-field-sub">
                          Updates perform a clean replace to remove outdated files while preserving
                          your saved mod settings.
                        </div>

                        {showCustomMod && modReleases.length > 0 && (
                          <div className="wb-drawer">
                            <div className="wb-row wb-row-center" style={{ gridTemplateColumns: "120px 1fr" }}>
                              <span className="tech-label">MOD VERSION</span>
                              <select
                                className="hw-select"
                                value={selectedModTag}
                                onChange={(e) => setSelectedModTag(e.target.value)}
                              >
                                {modReleases.map((r) => (
                                  <option key={r.tag} value={r.tag}>
                                    {r.tag} — {r.name} ({formatBytes(r.sizeBytes)})
                                  </option>
                                ))}
                              </select>
                            </div>
                            {selectedModRelease?.body && (
                              <div className="changelog-box">{selectedModRelease.body}</div>
                            )}
                            <div className="wb-inline-row">
                              {selectedModRelease && (
                                <button
                                  type="button"
                                  className="hw-btn hw-btn-phosphor"
                                  disabled={busyInstall}
                                  onClick={() => handleInstallModRelease(selectedModRelease)}
                                >
                                  <Download size={13} /> INSTALL {selectedModRelease.tag}
                                </button>
                              )}
                              <button
                                type="button"
                                className="hw-btn"
                                disabled={busyInstall}
                                onClick={() => handleImportLocalModZip(activeBundle)}
                              >
                                <Upload size={13} /> IMPORT LOCAL .ZIP
                              </button>
                            </div>
                          </div>
                        )}
                      </div>
                    </div>
                  </div>

                  {/* 03 // GAME & LAUNCH SETTINGS */}
                  <div className="wb-section">
                    <div className="wb-section-head">
                      <h2 className="tech-label tech-label-bright">
                        03 // GAME &amp; LAUNCH SETTINGS
                      </h2>
                      <span
                        className={`mono ${
                          activeBundle.effectiveInstallDir ? "text-phosphor" : "text-amber"
                        }`}
                        style={{ fontSize: 10 }}
                      >
                        {activeBundle.settings.installDirOverride
                          ? "CUSTOM PATH"
                          : activeBundle.detectedInstallDir
                          ? "STEAM AUTO-DETECTED"
                          : "PATH REQUIRED"}
                      </span>
                    </div>

                    <div className="wb-row wb-row-center">
                      <div className="wb-field-label">Game Path</div>
                      <div style={{ display: "flex", gap: 8 }}>
                        <input
                          className="hw-input"
                          style={{ flex: 1 }}
                          value={activeBundle.effectiveInstallDir ?? ""}
                          placeholder="Not detected — click Browse to locate install folder..."
                          readOnly
                        />
                        <button type="button" className="hw-btn" onClick={handleBrowseGameDir}>
                          BROWSE
                        </button>
                        {activeBundle.settings.installDirOverride && (
                          <button type="button" className="hw-btn" onClick={handleResetGameDir}>
                            RESET
                          </button>
                        )}
                      </div>
                    </div>

                    <div className="wb-row wb-row-center">
                      <div className="wb-field-label">Launch Arguments</div>
                      <input
                        className="hw-input"
                        value={
                          activeBundle.settings.customLaunchArgs ??
                          activeBundle.game.launchArgs.join(" ")
                        }
                        placeholder="Optional command-line flags (e.g. -dx11)"
                        onChange={(e) =>
                          saveGameSettings({ customLaunchArgs: e.target.value })
                        }
                      />
                    </div>

                    <div className="wb-grid-2">
                      <div className="wb-split-cell">
                        <div>
                          <div className="wb-field-label">Inject Delay (ms)</div>
                          <div className="wb-field-sub">Wait time after process spawn</div>
                        </div>
                        <input
                          type="number"
                          className="hw-input"
                          style={{ width: 96, textAlign: "right" }}
                          min={0}
                          step={500}
                          value={
                            activeBundle.settings.injectDelayMs ??
                            activeBundle.game.injectDelayMs
                          }
                          onChange={(e) =>
                            saveGameSettings({
                              injectDelayMs: Math.max(0, Number(e.target.value) || 0),
                            })
                          }
                        />
                      </div>

                      <div className="wb-split-cell">
                        <div style={{ minWidth: 0 }}>
                          <div className="wb-field-label">Target Process</div>
                          <div
                            className="mono text-muted"
                            style={{
                              fontSize: 11,
                              overflow: "hidden",
                              textOverflow: "ellipsis",
                              whiteSpace: "nowrap",
                            }}
                          >
                            {activeBundle.game.targetProcessName}
                          </div>
                        </div>
                        <span className="stamp stamp-muted">WIN64</span>
                      </div>
                    </div>

                    <div className="wb-grid-2-plain">
                      <div className="wb-split-cell">
                        <div>
                          <div className="wb-field-label">Nullify Built-in VR Plugins</div>
                          <div className="wb-field-sub">Prevents native OpenXR conflicts</div>
                        </div>
                        <MechSwitch
                          label="Nullify Built-in VR Plugins"
                          checked={
                            activeBundle.settings.nullifyVrPlugins ??
                            activeBundle.game.nullifyVrPlugins
                          }
                          onChange={(next) => saveGameSettings({ nullifyVrPlugins: next })}
                        />
                      </div>

                      <div className="wb-split-cell">
                        <div>
                          <div className="wb-field-label">Focus Game Window on Inject</div>
                          <div className="wb-field-sub">Ensures input &amp; mirror capture</div>
                        </div>
                        <MechSwitch
                          label="Focus Game Window on Inject"
                          checked={activeBundle.settings.focusGameOnInject ?? true}
                          onChange={(next) => saveGameSettings({ focusGameOnInject: next })}
                        />
                      </div>
                    </div>

                    {activeBundle.game.notes && (
                      <div className="wb-note">{activeBundle.game.notes}</div>
                    )}
                  </div>
                </div>

                {/* Right Sticky Launch Rail (30%) */}
                <aside className="launch-rail">
                  <div className="launch-rail-top">
                    <div className="rail-banner">
                      {activeArt && (
                        <img
                          src={activeArt.cover}
                          alt={activeBundle.game.name}
                          className="rail-banner-img"
                          style={{ objectPosition: activeArt.bannerPosition }}
                          draggable={false}
                        />
                      )}
                      <div className="rail-banner-scrim" />
                      <div className="rail-banner-content">
                        <span className="rail-banner-title">{activeBundle.game.name}</span>
                        <span className="mono text-phosphor" style={{ fontSize: 10 }}>
                          {activeBundle.modStatus.installedVersion ?? "NO MOD"}
                        </span>
                      </div>
                    </div>

                    {launchState.isRunningUninjected ? (
                      <button
                        type="button"
                        className={`signal-btn machined ${busyLaunch ? "launching" : ""}`}
                        style={{ width: "100%" }}
                        disabled={busyLaunch || busyInstall || !launchState.canProceed}
                        onClick={handleInjectRunning}
                      >
                        <Play size={14} fill="currentColor" />
                        {busyLaunch ? "INJECTING..." : "INJECT UEVR"}
                      </button>
                    ) : (
                      <button
                        type="button"
                        className={`signal-btn machined ${busyLaunch ? "launching" : ""}`}
                        style={{ width: "100%" }}
                        disabled={busyLaunch || busyInstall || !launchState.canProceed}
                        onClick={handleLaunchVR}
                      >
                        <Play size={14} fill="currentColor" />
                        {busyLaunch ? "LAUNCHING..." : "LAUNCH IN VR"}
                      </button>
                    )}

                    {launchState.showSetupBtn && (
                      <button
                        type="button"
                        className="hw-btn hw-btn-phosphor machined"
                        style={{ width: "100%" }}
                        disabled={busyInstall || busyLaunch || !launchState.canOneClickSetup}
                        onClick={handleDownloadRecommendedSetup}
                      >
                        <Download size={13} />
                        {launchState.setupBtnLabel}
                      </button>
                    )}

                    {launchState.missingHint && (
                      <div className="hero-hint" style={{ textAlign: "center" }}>
                        {launchState.missingHint}
                      </div>
                    )}
                  </div>

                  {/* Pre-Flight Checklist */}
                  <div className="rail-preflight">
                    <div className="tech-label" style={{ marginBottom: 4 }}>
                      PRE-FLIGHT CHECKLIST
                    </div>

                    <div className="preflight-row">
                      <span className="preflight-key">
                        <span
                          className={`led-square ${
                            activeBundle.effectiveInstallDir ? "led-phosphor" : "led-amber"
                          }`}
                        />
                        {activeBundle.settings.installDirOverride
                          ? "CUSTOM GAME PATH"
                          : "STEAM AUTO-DETECTED"}
                      </span>
                      <span
                        className={
                          activeBundle.effectiveInstallDir ? "text-phosphor" : "text-amber"
                        }
                      >
                        {activeBundle.effectiveInstallDir ? "OK" : "MISSING"}
                      </span>
                    </div>

                    <div className="preflight-row">
                      <span className="preflight-key">
                        <span
                          className={`led-square ${
                            activeBundle.uevrReady ? "led-phosphor" : "led-amber"
                          }`}
                        />
                        UEVR RUNTIME
                      </span>
                      <span className={activeBundle.uevrReady ? "text-phosphor" : "text-amber"}>
                        {activeBundle.uevrReady ? selectedRuntime.toUpperCase() : "MISSING"}
                      </span>
                    </div>

                    <div className="preflight-row">
                      <span className="preflight-key">
                        <span
                          className={`led-square ${
                            activeBundle.modStatus.profileExists
                              ? activeModUpdate?.updateAvailable
                                ? "led-amber"
                                : "led-phosphor"
                              : "led-amber"
                          }`}
                        />
                        MOD PROFILE
                      </span>
                      <span
                        className={
                          activeBundle.modStatus.profileExists
                            ? activeModUpdate?.updateAvailable
                              ? "text-amber"
                              : "text-phosphor"
                            : "text-amber"
                        }
                      >
                        {activeBundle.modStatus.profileExists
                          ? activeBundle.modStatus.installedVersion ?? "INSTALLED"
                          : "MISSING"}
                      </span>
                    </div>
                  </div>

                  {/* Pinned Live Activity Log */}
                  <div className="rail-log-wrap">
                    <div className="rail-log-head">
                      <span className="mono" style={{ fontSize: 10, letterSpacing: "0.08em", display: "flex", alignItems: "center", gap: 7 }}>
                        <span
                          className={`led-square led-phosphor ${
                            busyLaunch || busyInstall ? "animate-led" : ""
                          }`}
                        />
                        ACTIVITY LOG [LIVE]
                      </span>
                      <button
                        type="button"
                        className="rail-log-clear"
                        onClick={() => setLogs([])}
                      >
                        CLEAR
                      </button>
                    </div>
                    <div className="rail-log-body">
                      {logs.length === 0 ? (
                        <div className="text-muted">
                          Ready. Click LAUNCH IN VR to start the game and inject UEVR.
                        </div>
                      ) : (
                        logs.map((line, idx) => (
                          <div key={idx} className="log-entry">
                            {line}
                          </div>
                        ))
                      )}
                    </div>
                  </div>
                </aside>
              </div>
            </section>
          )}

          {/* =================================================================
              SCREEN 3: SETTINGS (OPTICAL HUD STUDIO + LAUNCHER & UPDATES)
              ================================================================= */}
          {activeScreen === "settings" && (
            <section className="settings-screen">
              {/* Top Sub-Navigation Tabs */}
              <div className="settings-tabs">
                <button
                  type="button"
                  className={`settings-tab-btn ${settingsTab === "hud" ? "active" : ""}`}
                  onClick={() => setSettingsTab("hud")}
                >
                  01 // OPENXR PERFORMANCE HUD
                </button>
                <button
                  type="button"
                  className={`settings-tab-btn ${settingsTab === "updates" ? "active" : ""}`}
                  onClick={() => setSettingsTab("updates")}
                >
                  02 // LAUNCHER &amp; UPDATES
                  {pendingUpdateVersion && (
                    <span className="led-square led-signal animate-led" />
                  )}
                </button>
              </div>

              {/* TAB 1: OPENXR PERFORMANCE HUD (45% / 55% Split) */}
              {settingsTab === "hud" && (
                <div className="hud-studio">
                  {/* Left Column (45%): HUD Controls */}
                  <div className="hud-controls-col">
                    {/* Switches Block */}
                    <div className="hud-block">
                      <div className="hud-switch-row">
                        <div>
                          <div className="wb-field-label">Show In-Headset Performance HUD</div>
                          <div className="wb-field-sub">
                            Native Rust OpenXR API layer (DX11 &amp; DX12). Press{" "}
                            <span className="mono text-bone">Ctrl+F11</span> in-game to toggle.
                          </div>
                        </div>
                        <MechSwitch
                          label="Show In-Headset Performance HUD"
                          checked={hudOn}
                          disabled={busyPerfToggle}
                          onChange={(next) => updatePerfSettings({ enabled: next })}
                        />
                      </div>

                      <div className="hud-switch-row">
                        <div>
                          <div className="wb-field-label">
                            Keep OpenXR Layer Loaded (Standby)
                          </div>
                          <div className="wb-field-sub">
                            ~0% overhead while hidden so you can toggle mid-game.
                          </div>
                        </div>
                        <MechSwitch
                          label="Keep OpenXR Layer Loaded"
                          checked={perfStatus?.settings.layerEnabled ?? true}
                          disabled={busyPerfToggle}
                          onChange={(next) => updatePerfSettings({ layerEnabled: next })}
                        />
                      </div>

                      <div className="hud-switch-row">
                        <div>
                          <div className="wb-field-label">
                            Show in Recordings &amp; Desktop Mirror
                          </div>
                          <div className="wb-field-sub">
                            Composites HUD onto DX11/DX12 desktop window for OBS &amp; NVIDIA.
                          </div>
                        </div>
                        <MechSwitch
                          label="Show in Recordings and Desktop Mirror"
                          checked={perfStatus?.settings.showInRecordings ?? false}
                          disabled={busyPerfToggle}
                          onChange={(next) => updatePerfSettings({ showInRecordings: next })}
                        />
                      </div>

                      {(perfStatus?.settings.showInRecordings ?? false) && (
                        <div>
                          <div className="tech-label" style={{ marginBottom: 6 }}>
                            RECORDING OVERLAY CORNER
                          </div>
                          <div className="seg-group-full seg-group-4">
                            {(
                              [
                                ["top-left", "Top Left"],
                                ["top-right", "Top Right"],
                                ["bottom-left", "Bot Left"],
                                ["bottom-right", "Bot Right"],
                              ] as [RecordingCorner, string][]
                            ).map(([val, lbl]) => (
                              <button
                                key={val}
                                type="button"
                                className={`seg-btn ${
                                  (perfStatus?.settings.recordingCorner ?? "top-left") === val
                                    ? "active"
                                    : ""
                                }`}
                                onClick={() =>
                                  updatePerfSettings({ recordingCorner: val })
                                }
                              >
                                {lbl}
                              </button>
                            ))}
                          </div>
                        </div>
                      )}

                      {hudOn && uevrConn.connected && !hudLive && (
                        <div className="hw-alert hw-alert-amber">
                          <AlertTriangle size={14} style={{ flexShrink: 0 }} />
                          <span>
                            <strong>Restart game to show HUD:</strong> OpenXR layer was not
                            loaded when this game booted (or game is running in OpenVR mode).
                          </span>
                        </div>
                      )}
                    </div>

                    {/* Segmented Controls Block */}
                    <div className="hud-block">
                      <div>
                        <div className="tech-label" style={{ marginBottom: 8 }}>
                          ATTACH TO
                        </div>
                        <div className="seg-group-full seg-group-3">
                          <button
                            type="button"
                            className={`seg-btn ${currentHudAnchor === "head" ? "active" : ""}`}
                            onClick={() => updatePerfSettings({ anchor: "head" })}
                          >
                            Headset (View)
                          </button>
                          <button
                            type="button"
                            className={`seg-btn ${
                              currentHudAnchor === "left-controller" ? "active" : ""
                            }`}
                            onClick={() =>
                              updatePerfSettings({ anchor: "left-controller" })
                            }
                          >
                            Left Hand
                          </button>
                          <button
                            type="button"
                            className={`seg-btn ${
                              currentHudAnchor === "right-controller" ? "active" : ""
                            }`}
                            onClick={() =>
                              updatePerfSettings({ anchor: "right-controller" })
                            }
                          >
                            Right Hand
                          </button>
                        </div>
                      </div>

                      {currentHudAnchor !== "head" && (
                        <div className="hud-switch-row">
                          <div>
                            <div className="wb-field-label">Always Face Headset</div>
                            <div className="wb-field-sub">
                              Billboards the controller HUD toward your eyes
                            </div>
                          </div>
                          <MechSwitch
                            label="Always Face Headset"
                            checked={perfStatus?.settings.ctrlFaceHead ?? false}
                            onChange={(next) => updatePerfSettings({ ctrlFaceHead: next })}
                          />
                        </div>
                      )}

                      <div>
                        <div className="tech-label" style={{ marginBottom: 8 }}>
                          DISPLAY MODE
                        </div>
                        <div className="seg-group-full seg-group-3">
                          <button
                            type="button"
                            className={`seg-btn ${
                              currentHudDisplayMode === "fps-only" ? "active" : ""
                            }`}
                            onClick={() =>
                              updatePerfSettings({
                                displayMode: "fps-only",
                                compactMode: false,
                              })
                            }
                          >
                            FPS Only
                          </button>
                          <button
                            type="button"
                            className={`seg-btn ${
                              currentHudDisplayMode === "compact" ? "active" : ""
                            }`}
                            onClick={() =>
                              updatePerfSettings({
                                displayMode: "compact",
                                compactMode: true,
                              })
                            }
                          >
                            Compact
                          </button>
                          <button
                            type="button"
                            className={`seg-btn ${
                              currentHudDisplayMode === "full" ? "active" : ""
                            }`}
                            onClick={() =>
                              updatePerfSettings({
                                displayMode: "full",
                                compactMode: false,
                              })
                            }
                          >
                            Full Telemetry
                          </button>
                        </div>
                      </div>
                    </div>

                    {/* Ruler-Ticked Hardware Faders Block */}
                    <div className="hud-block">
                      <HardwareFader
                        label="HUD SCALE"
                        valueDisplay={`${perfStatus?.settings.scalePct ?? 100}%`}
                        min={50}
                        max={200}
                        step={5}
                        value={perfStatus?.settings.scalePct ?? 100}
                        ticks={["50%", "100%", "150%", "200%"]}
                        onChange={(v) => updatePerfSettings({ scalePct: v })}
                      />

                      <HardwareFader
                        label="BACKDROP OPACITY"
                        valueDisplay={`${perfStatus?.settings.opacityPct ?? 85}%`}
                        min={20}
                        max={100}
                        step={5}
                        value={perfStatus?.settings.opacityPct ?? 85}
                        ticks={["20%", "60%", "100%"]}
                        onChange={(v) => updatePerfSettings({ opacityPct: v })}
                      />
                    </div>

                    {/* Live Telemetry Readout (when active in VR) */}
                    {hudLive && hudOn && perfStatus && (
                      <div className="hud-block">
                        <div className="tech-label text-phosphor">
                          LIVE TELEMETRY // {perfStatus.telemetry.graphicsApi}
                        </div>
                        <div className="telemetry-readout-grid">
                          <div className="telemetry-readout-cell">
                            <span className="telemetry-readout-k">FPS / AVG / P99</span>
                            <span className="telemetry-readout-v text-phosphor">
                              {perfStatus.telemetry.fps.toFixed(0)} /{" "}
                              {perfStatus.telemetry.fpsAvg.toFixed(0)} /{" "}
                              {perfStatus.telemetry.fpsP99.toFixed(0)}
                            </span>
                          </div>
                          <div className="telemetry-readout-cell">
                            <span className="telemetry-readout-k">HEADROOM</span>
                            <span className="telemetry-readout-v">
                              {perfStatus.telemetry.headroomPct}%
                            </span>
                          </div>
                          <div className="telemetry-readout-cell">
                            <span className="telemetry-readout-k">GPU FRAME / LOAD</span>
                            <span className="telemetry-readout-v">
                              {perfStatus.telemetry.gpuMs.toFixed(1)}ms •{" "}
                              {perfStatus.telemetry.gpuLoadPct !== null
                                ? `${perfStatus.telemetry.gpuLoadPct}%`
                                : "--"}
                            </span>
                          </div>
                          <div className="telemetry-readout-cell">
                            <span className="telemetry-readout-k">CPU / PEAK CORE</span>
                            <span className="telemetry-readout-v">
                              {perfStatus.telemetry.cpuMs.toFixed(1)}ms •{" "}
                              {perfStatus.telemetry.cpuLoadPct}% ({perfStatus.telemetry.maxCoreLoadPct}%)
                            </span>
                          </div>
                          <div className="telemetry-readout-cell">
                            <span className="telemetry-readout-k">VRAM</span>
                            <span className="telemetry-readout-v">
                              {perfStatus.telemetry.vramPct !== null
                                ? `${(perfStatus.telemetry.vramUsedMb / 1024).toFixed(1)}/${(
                                    perfStatus.telemetry.vramTotalMb / 1024
                                  ).toFixed(1)} GB`
                                : "--"}
                            </span>
                          </div>
                          <div className="telemetry-readout-cell">
                            <span className="telemetry-readout-k">GPU TEMP</span>
                            <span className="telemetry-readout-v">
                              {perfStatus.telemetry.gpuTempC !== null
                                ? `${perfStatus.telemetry.gpuTempC}°C`
                                : "--"}
                            </span>
                          </div>
                        </div>
                      </div>
                    )}
                  </div>

                  {/* Right Column (55%): Live Optical Viewfinder OR Controller Placement Studio */}
                  <div className="hud-canvas-col">
                    {currentHudAnchor === "head" ? (
                      <FovPositionPad
                        offsetXMm={
                          perfStatus?.settings.headOffsetXMm ?? DEFAULT_HEAD_OFFSET_X_MM
                        }
                        offsetYMm={
                          perfStatus?.settings.headOffsetYMm ?? DEFAULT_HEAD_OFFSET_Y_MM
                        }
                        scalePct={perfStatus?.settings.scalePct ?? 100}
                        opacityPct={perfStatus?.settings.opacityPct ?? 85}
                        displayMode={currentHudDisplayMode}
                        onChange={(xMm, yMm) =>
                          updatePerfSettings({ headOffsetXMm: xMm, headOffsetYMm: yMm })
                        }
                        onReset={() =>
                          updatePerfSettings({
                            headOffsetXMm: DEFAULT_HEAD_OFFSET_X_MM,
                            headOffsetYMm: DEFAULT_HEAD_OFFSET_Y_MM,
                          })
                        }
                      />
                    ) : (
                      (() => {
                        const isLeft = currentHudAnchor === "left-controller";
                        const handSign = isLeft ? 1 : -1;
                        const handLabel = isLeft ? "LEFT CONTROLLER" : "RIGHT CONTROLLER";
                        const otherHandLabel = isLeft ? "Right" : "Left";
                        const detected = isLeft
                          ? perfStatus?.telemetry.leftControllerDetected ?? false
                          : perfStatus?.telemetry.rightControllerDetected ?? false;
                        const tracked = isLeft
                          ? perfStatus?.telemetry.leftControllerTracked ?? false
                          : perfStatus?.telemetry.rightControllerTracked ?? false;
                        const editModeActive = perfStatus?.telemetry.editModeActive ?? false;
                        const editGrabbing = perfStatus?.telemetry.editGrabbing ?? false;
                        const faceHead = perfStatus?.settings.ctrlFaceHead ?? false;
                        const oxMm = perfStatus?.settings.ctrlOffsetXMm ?? 0;
                        const oyMm = perfStatus?.settings.ctrlOffsetYMm ?? 70;
                        const ozMm = perfStatus?.settings.ctrlOffsetZMm ?? 40;
                        const pitchDeg = perfStatus?.settings.ctrlRotPitchDeg ?? -30;
                        const yawDeg = perfStatus?.settings.ctrlRotYawDeg ?? 0;
                        const rollDeg = perfStatus?.settings.ctrlRotRollDeg ?? 0;

                        const fmtCm = (mm: number) =>
                          `${mm >= 0 ? "+" : ""}${(mm / 10).toFixed(1)} cm`;
                        const fmtDeg = (deg: number) => `${deg >= 0 ? "+" : ""}${deg}°`;

                        return (
                          <div className="ctrl-studio-wrap">
                            <div className="vf-studio-head" style={{ marginBottom: 0 }}>
                              <span className="tech-label tech-label-bright">
                                {handLabel} RELATIVE PLACEMENT
                              </span>
                              <div className="vf-studio-head-right">
                                {hudLive && (
                                  <span
                                    className={`stamp ${
                                      editGrabbing || tracked
                                        ? "stamp-phosphor"
                                        : detected
                                        ? "stamp-amber"
                                        : "stamp-muted"
                                    }`}
                                  >
                                    <span
                                      className={`led-square ${
                                        editGrabbing || tracked
                                          ? "led-phosphor"
                                          : detected
                                          ? "led-amber"
                                          : "led-off"
                                      }`}
                                    />
                                    {editGrabbing
                                      ? "GRABBING IN VR"
                                      : tracked
                                      ? "TRACKED"
                                      : detected
                                      ? "IDLE"
                                      : "WAITING"}
                                  </span>
                                )}
                                <button
                                  type="button"
                                  className={
                                    editModeActive
                                      ? "signal-btn signal-btn-sm machined"
                                      : "hw-btn hw-btn-sm"
                                  }
                                  onClick={() => togglePerfEditMode(!editModeActive)}
                                >
                                  {editModeActive
                                    ? "DONE EDITING (SAVE)"
                                    : "EDIT PLACEMENT IN VR"}
                                </button>
                              </div>
                            </div>

                            {editModeActive && (
                              <div
                                className={`hw-alert ${
                                  editGrabbing ? "hw-alert-phosphor" : "hw-alert-amber"
                                }`}
                              >
                                <div>
                                  <div className="mono" style={{ fontWeight: 600 }}>
                                    {editGrabbing
                                      ? `GRABBING HUD WITH ${otherHandLabel.toUpperCase()} CONTROLLER — RELEASE TO LOCK`
                                      : "VR PLACEMENT EDIT MODE ACTIVE"}
                                  </div>
                                  <div className="text-muted" style={{ fontSize: 11, marginTop: 4 }}>
                                    Hold {otherHandLabel} Grip or Trigger in-headset to move and
                                    rotate the HUD relative to your {handLabel.toLowerCase()}.
                                  </div>
                                </div>
                              </div>
                            )}

                            {/* Quick Presets */}
                            <div>
                              <div className="tech-label" style={{ marginBottom: 8 }}>
                                HARDWARE PRESETS
                              </div>
                              <div className="wb-inline-row">
                                <button
                                  type="button"
                                  className="hw-btn hw-btn-sm"
                                  onClick={() =>
                                    updatePerfSettings({
                                      ctrlOffsetXMm: 0,
                                      ctrlOffsetYMm: 70,
                                      ctrlOffsetZMm: 40,
                                      ctrlRotPitchDeg: -30,
                                      ctrlRotYawDeg: 0,
                                      ctrlRotRollDeg: 0,
                                      ctrlFaceHead: false,
                                    })
                                  }
                                >
                                  ABOVE CONTROLLER
                                </button>
                                <button
                                  type="button"
                                  className="hw-btn hw-btn-sm"
                                  onClick={() =>
                                    updatePerfSettings({
                                      ctrlOffsetXMm: 55 * handSign,
                                      ctrlOffsetYMm: 15,
                                      ctrlOffsetZMm: 95,
                                      ctrlRotPitchDeg: -15,
                                      ctrlRotYawDeg: 75 * handSign,
                                      ctrlRotRollDeg: 0,
                                      ctrlFaceHead: false,
                                    })
                                  }
                                >
                                  INNER WRIST (WATCH)
                                </button>
                                <button
                                  type="button"
                                  className="hw-btn hw-btn-sm"
                                  onClick={() =>
                                    updatePerfSettings({
                                      ctrlOffsetXMm: 0,
                                      ctrlOffsetYMm: 45,
                                      ctrlOffsetZMm: 95,
                                      ctrlRotPitchDeg: -80,
                                      ctrlRotYawDeg: 0,
                                      ctrlRotRollDeg: 0,
                                      ctrlFaceHead: false,
                                    })
                                  }
                                >
                                  TOP OF WRIST
                                </button>
                                <button
                                  type="button"
                                  className="hw-btn hw-btn-sm"
                                  onClick={() =>
                                    updatePerfSettings({
                                      ctrlOffsetXMm: 85 * handSign,
                                      ctrlOffsetYMm: 30,
                                      ctrlOffsetZMm: 20,
                                      ctrlRotPitchDeg: 0,
                                      ctrlRotYawDeg: 0,
                                      ctrlRotRollDeg: 0,
                                      ctrlFaceHead: true,
                                    })
                                  }
                                >
                                  SIDE FLOATING
                                </button>
                                <button
                                  type="button"
                                  className="hw-btn hw-btn-sm"
                                  onClick={() =>
                                    updatePerfSettings({
                                      ctrlOffsetXMm: 0,
                                      ctrlOffsetYMm: 70,
                                      ctrlOffsetZMm: 40,
                                      ctrlRotPitchDeg: -30,
                                      ctrlRotYawDeg: 0,
                                      ctrlRotRollDeg: 0,
                                      ctrlFaceHead: false,
                                    })
                                  }
                                >
                                  <RotateCcw size={11} /> RESET
                                </button>
                              </div>
                            </div>

                            {/* 6-DOF Ruler Faders */}
                            <div
                              className="wb-drawer"
                              style={{ background: "var(--viewport)", padding: 18 }}
                            >
                              <div className="ctrl-fader-grid">
                                <HardwareFader
                                  label="X — LEFT / RIGHT"
                                  valueDisplay={fmtCm(oxMm)}
                                  min={-250}
                                  max={250}
                                  step={5}
                                  value={oxMm}
                                  onChange={(v) => updatePerfSettings({ ctrlOffsetXMm: v })}
                                />
                                <HardwareFader
                                  label="PITCH — TILT"
                                  valueDisplay={fmtDeg(pitchDeg)}
                                  min={-180}
                                  max={180}
                                  step={5}
                                  value={pitchDeg}
                                  disabled={faceHead}
                                  onChange={(v) => updatePerfSettings({ ctrlRotPitchDeg: v })}
                                />
                                <HardwareFader
                                  label="Y — DOWN / UP"
                                  valueDisplay={fmtCm(oyMm)}
                                  min={-250}
                                  max={250}
                                  step={5}
                                  value={oyMm}
                                  onChange={(v) => updatePerfSettings({ ctrlOffsetYMm: v })}
                                />
                                <HardwareFader
                                  label="YAW — TURN"
                                  valueDisplay={fmtDeg(yawDeg)}
                                  min={-180}
                                  max={180}
                                  step={5}
                                  value={yawDeg}
                                  disabled={faceHead}
                                  onChange={(v) => updatePerfSettings({ ctrlRotYawDeg: v })}
                                />
                                <HardwareFader
                                  label="Z — FWD / WRIST"
                                  valueDisplay={fmtCm(ozMm)}
                                  min={-250}
                                  max={250}
                                  step={5}
                                  value={ozMm}
                                  onChange={(v) => updatePerfSettings({ ctrlOffsetZMm: v })}
                                />
                                <HardwareFader
                                  label="ROLL — TWIST"
                                  valueDisplay={fmtDeg(rollDeg)}
                                  min={-180}
                                  max={180}
                                  step={5}
                                  value={rollDeg}
                                  disabled={faceHead}
                                  onChange={(v) => updatePerfSettings({ ctrlRotRollDeg: v })}
                                />
                              </div>
                            </div>
                          </div>
                        );
                      })()
                    )}
                  </div>
                </div>
              )}

              {/* TAB 2: LAUNCHER & UPDATES */}
              {settingsTab === "updates" && (
                <div className="updates-tab-wrap">
                  {/* Block 1: Hardware & Launcher Specification */}
                  <div className="spec-block">
                    <div className="tech-label tech-label-bright">
                      HARDWARE &amp; LAUNCHER SPECIFICATION
                    </div>

                    {launcherUpdateError && (
                      <div className="hw-alert hw-alert-error">
                        <AlertTriangle size={14} style={{ flexShrink: 0 }} />
                        <span style={{ flex: 1 }}>{launcherUpdateError}</span>
                        <button
                          type="button"
                          className="hw-btn hw-btn-sm"
                          onClick={() => setLauncherUpdateError(null)}
                        >
                          DISMISS
                        </button>
                      </div>
                    )}

                    {downloadProg?.id === "launcher:update" && (
                      <div className="hw-progress-wrap">
                        <div className="hw-progress-head">
                          <span>
                            {downloadProg.stage === "verifying"
                              ? `VERIFYING CHECKSUM // ${downloadProg.label}...`
                              : downloadProg.stage === "extracting"
                              ? `INSTALLING ${downloadProg.label}...`
                              : `DOWNLOADING ${downloadProg.label}...`}
                          </span>
                          <span className="text-phosphor">
                            {progressPct !== null
                              ? `${progressPct}% (${formatBytes(
                                  downloadProg.downloaded
                                )} / ${formatBytes(downloadProg.total ?? 0)})`
                              : formatBytes(downloadProg.downloaded)}
                          </span>
                        </div>
                        <div className="hw-progress-track">
                          <div
                            className="hw-progress-fill"
                            style={{
                              width:
                                downloadProg.stage === "verifying" ||
                                downloadProg.stage === "extracting"
                                  ? "100%"
                                  : `${progressPct ?? 25}%`,
                            }}
                          />
                        </div>
                      </div>
                    )}

                    <div className="spec-table">
                      <div className="spec-row">
                        <span className="tech-label">INSTALLED VERSION</span>
                        <span className="spec-val-mono" style={{ fontWeight: 600 }}>
                          v{launcherInfo?.version ?? "0.1.9"}
                        </span>
                      </div>

                      <div className="spec-row">
                        <span className="tech-label">BUILD TYPE</span>
                        <span className="mono text-phosphor" style={{ fontSize: 12 }}>
                          {launcherInfo?.installMode === "installed"
                            ? "[ INSTALLED // SIGNED TAURI UPDATER ]"
                            : launcherInfo?.installMode === "portable"
                            ? "[ PORTABLE // SELF-CONTAINED ]"
                            : "[ DEVELOPMENT BUILD ]"}
                        </span>
                      </div>

                      <div className="spec-row">
                        <span className="tech-label">OPENXR API LAYER PATH</span>
                        <span className="spec-val-mono text-muted" style={{ fontSize: 11 }}>
                          {perfStatus?.manifestPath || "Not registered yet"}
                        </span>
                      </div>

                      <div className="spec-row spec-row-top">
                        <span className="tech-label" style={{ paddingTop: 6 }}>
                          MAINTENANCE
                        </span>
                        <div className="wb-control-stack">
                          {pendingUpdateVersion && (
                            <div className="wb-drawer" style={{ background: "var(--terminal)" }}>
                              <div className="wb-inline-row" style={{ justifyContent: "space-between" }}>
                                <span className="mono text-phosphor" style={{ fontWeight: 600 }}>
                                  NEW VERSION AVAILABLE: v{pendingUpdateVersion}
                                  {pendingUpdateDate
                                    ? ` • ${formatShortDate(pendingUpdateDate)}`
                                    : ""}
                                </span>
                                <button
                                  type="button"
                                  className="signal-btn signal-btn-sm machined"
                                  disabled={installingLauncherUpdate}
                                  onClick={handleInstallLatestLauncherUpdate}
                                >
                                  <Download size={13} />
                                  {installingLauncherUpdate
                                    ? "UPDATING..."
                                    : `UPDATE TO v${pendingUpdateVersion}`}
                                </button>
                              </div>
                              {pendingUpdateNotes && (
                                <div className="changelog-box">{pendingUpdateNotes}</div>
                              )}
                            </div>
                          )}

                          <div className="wb-inline-row">
                            <button
                              type="button"
                              className="hw-btn"
                              disabled={checkingLauncherUpdate || installingLauncherUpdate}
                              onClick={() => checkForLauncherUpdate(false)}
                            >
                              <RefreshCw size={13} />
                              {checkingLauncherUpdate ? "CHECKING..." : "CHECK FOR UPDATES"}
                            </button>
                            <button
                              type="button"
                              className="hw-btn"
                              onClick={handleToggleLauncherHistory}
                            >
                              <RotateCcw size={13} />
                              PREVIOUS VERSIONS
                              {showLauncherHistory ? (
                                <ChevronUp size={13} />
                              ) : (
                                <ChevronDown size={13} />
                              )}
                            </button>
                            {launcherUpdateStatus && !pendingUpdateVersion && (
                              <span className="mono text-muted" style={{ fontSize: 11 }}>
                                {launcherUpdateStatus}
                              </span>
                            )}
                          </div>

                          {showLauncherHistory && (
                            <div className="wb-drawer" style={{ background: "var(--terminal)" }}>
                              <div className="wb-inline-row" style={{ justifyContent: "space-between" }}>
                                <span className="mono text-muted" style={{ fontSize: 11 }}>
                                  GITHUB RELEASES // {launcherInfo?.repo ?? "chesjon/VRModLauncher"}
                                </span>
                                <button
                                  type="button"
                                  className="hw-btn hw-btn-sm"
                                  disabled={loadingLauncherReleases || installingLauncherUpdate}
                                  onClick={() => loadLauncherReleases()}
                                >
                                  <RefreshCw size={11} /> REFRESH
                                </button>
                              </div>

                              {launcherReleasesError && (
                                <div className="hw-alert hw-alert-error">
                                  <AlertTriangle size={13} />
                                  <span>{launcherReleasesError}</span>
                                </div>
                              )}

                              {loadingLauncherReleases ? (
                                <div className="mono text-muted" style={{ fontSize: 11 }}>
                                  LOADING RELEASES...
                                </div>
                              ) : launcherReleases.length === 0 ? (
                                <div className="mono text-muted" style={{ fontSize: 11 }}>
                                  NO DOWNLOADABLE RELEASES FOUND.
                                </div>
                              ) : (
                                <>
                                  <select
                                    className="hw-select"
                                    value={selectedLauncherTag}
                                    onChange={(e) => {
                                      setSelectedLauncherTag(e.target.value);
                                      setConfirmRollbackTag(null);
                                    }}
                                  >
                                    {launcherReleases.map((r) => {
                                      const isCurrent = r.version === launcherInfo?.version;
                                      const size =
                                        launcherInfo?.installMode === "portable"
                                          ? r.portableSizeBytes || r.setupSizeBytes
                                          : r.setupSizeBytes || r.portableSizeBytes;
                                      return (
                                        <option key={r.tag} value={r.tag}>
                                          {r.tag}
                                          {isCurrent ? " (Current)" : ""}
                                          {r.publishedAt
                                            ? ` • ${formatShortDate(r.publishedAt)}`
                                            : ""}
                                          {size > 0 ? ` (${formatBytes(size)})` : ""}
                                        </option>
                                      );
                                    })}
                                  </select>

                                  {selectedLauncherRelease?.body && (
                                    <div className="changelog-box">
                                      {selectedLauncherRelease.body}
                                    </div>
                                  )}

                                  {selectedLauncherRelease && (() => {
                                    const isCurrent =
                                      selectedLauncherRelease.version === launcherInfo?.version;
                                    const curSem = parseSemver(launcherInfo?.version);
                                    const selSem = parseSemver(selectedLauncherRelease.version);
                                    const isDowngrade = Boolean(
                                      curSem && selSem && compareSemver(selSem, curSem) < 0
                                    );
                                    const actionLabel = isCurrent
                                      ? `REINSTALL ${selectedLauncherRelease.tag}`
                                      : isDowngrade
                                      ? `ROLL BACK TO ${selectedLauncherRelease.tag}`
                                      : `INSTALL ${selectedLauncherRelease.tag}`;

                                    return (
                                      <div className="wb-inline-row">
                                        {confirmRollbackTag === selectedLauncherRelease.tag ? (
                                          <>
                                            <button
                                              type="button"
                                              className="hw-btn hw-btn-amber"
                                              disabled={installingLauncherUpdate}
                                              onClick={() =>
                                                handleInstallSpecificLauncherRelease(
                                                  selectedLauncherRelease
                                                )
                                              }
                                            >
                                              <RotateCcw size={13} /> CONFIRM {actionLabel}
                                            </button>
                                            <button
                                              type="button"
                                              className="hw-btn"
                                              disabled={installingLauncherUpdate}
                                              onClick={() => setConfirmRollbackTag(null)}
                                            >
                                              CANCEL
                                            </button>
                                          </>
                                        ) : (
                                          <button
                                            type="button"
                                            className={
                                              isDowngrade
                                                ? "hw-btn hw-btn-amber"
                                                : "hw-btn hw-btn-phosphor"
                                            }
                                            disabled={installingLauncherUpdate}
                                            onClick={() =>
                                              setConfirmRollbackTag(selectedLauncherRelease.tag)
                                            }
                                          >
                                            {isDowngrade ? (
                                              <RotateCcw size={13} />
                                            ) : (
                                              <Download size={13} />
                                            )}
                                            {actionLabel}
                                          </button>
                                        )}
                                      </div>
                                    );
                                  })()}
                                </>
                              )}
                            </div>
                          )}
                        </div>
                      </div>
                    </div>
                  </div>

                  {/* Block 2: System & UEVR */}
                  <div className="spec-block">
                    <div className="tech-label tech-label-bright">SYSTEM &amp; UEVR</div>
                    <div className="spec-table">
                      <div className="spec-row">
                        <span className="tech-label">PRIVILEGE LEVEL</span>
                        <div>
                          {isAdmin ? (
                            <span className="mono text-phosphor" style={{ fontSize: 12 }}>
                              [ ADMINISTRATOR ELEVATED ]
                            </span>
                          ) : (
                            <button
                              type="button"
                              className="hw-btn hw-btn-amber"
                              onClick={handleRestartAsAdmin}
                            >
                              <Shield size={13} /> RESTART AS ADMINISTRATOR
                            </button>
                          )}
                        </div>
                      </div>

                      <div className="spec-row">
                        <span className="tech-label">CUSTOM UEVR DIRECTORY</span>
                        <div style={{ display: "flex", gap: 8 }}>
                          <input
                            className="hw-input"
                            style={{ flex: 1 }}
                            value={appSettings?.customUevrDir ?? ""}
                            placeholder="Optional fallback — uses managed UEVR downloads by default"
                            readOnly
                          />
                          <button
                            type="button"
                            className="hw-btn"
                            onClick={handleBrowseCustomUevrDir}
                          >
                            BROWSE
                          </button>
                          {appSettings?.customUevrDir && (
                            <button
                              type="button"
                              className="hw-btn"
                              onClick={handleClearCustomUevrDir}
                            >
                              CLEAR
                            </button>
                          )}
                        </div>
                      </div>

                      <div className="spec-row">
                        <span className="tech-label">CUSTOM CATALOG &amp; DATA</span>
                        <div>
                          <button
                            type="button"
                            className="hw-btn"
                            onClick={handleOpenAppData}
                          >
                            <FolderOpen size={13} /> OPEN APPDATA FOLDER
                          </button>
                        </div>
                      </div>
                    </div>
                  </div>

                  {/* Block 3: Activity Log Terminal */}
                  <div className="spec-block">
                    <div className="wb-section-head">
                      <span className="tech-label tech-label-bright">ACTIVITY LOG</span>
                      <button
                        type="button"
                        className="hw-btn hw-btn-sm"
                        onClick={() => setLogs([])}
                      >
                        CLEAR LOG
                      </button>
                    </div>
                    <div
                      className="rail-log-body"
                      style={{
                        background: "var(--terminal)",
                        border: "1px solid var(--hairline)",
                        minHeight: 140,
                        maxHeight: 220,
                      }}
                    >
                      {logs.length === 0 ? (
                        <div className="text-muted">No activity recorded yet.</div>
                      ) : (
                        logs.map((line, idx) => (
                          <div key={idx} className="log-entry">
                            {line}
                          </div>
                        ))
                      )}
                    </div>
                  </div>
                </div>
              )}
            </section>
          )}
        </main>
      </div>
    </div>
  );
}
