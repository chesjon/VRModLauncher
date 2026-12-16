import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { open } from "@tauri-apps/plugin-dialog";
import { check, type Update } from "@tauri-apps/plugin-updater";
import { relaunch } from "@tauri-apps/plugin-process";
import {
  Activity,
  AlertTriangle,
  ArrowUpCircle,
  CheckCircle2,
  ChevronDown,
  ChevronLeft,
  ChevronUp,
  Download,
  FolderOpen,
  Gamepad2,
  Plus,
  RefreshCw,
  RotateCcw,
  Shield,
  Terminal,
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

type TopTab = "library" | "settings";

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

  // Installed profile exists without a semver tag (e.g. "Existing profile" or local zip)
  return {
    status: "update_available",
    installedVersion,
    latestRelease,
    updateAvailable: true,
  };
}

function PillToggle({
  checked,
  onChange,
  label,
}: {
  checked: boolean;
  onChange: (next: boolean) => void;
  label: string;
}) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={checked}
      aria-label={label}
      className={`pill-toggle ${checked ? "on" : ""}`}
      onClick={() => onChange(!checked)}
    >
      <span className="pill-toggle-text">{checked ? "ON" : "OFF"}</span>
      <span className="pill-toggle-thumb" />
    </button>
  );
}

export default function App() {
  const [activeTab, setActiveTab] = useState<TopTab>("library");
  const [selectedGameId, setSelectedGameId] = useState<string | null>(null);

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
  const [showLog, setShowLog] = useState(false);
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
    const ts = new Date().toLocaleTimeString();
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

  const activeBundle = useMemo(
    () => (selectedGameId ? bundles.find((b) => b.game.id === selectedGameId) ?? null : null),
    [bundles, selectedGameId]
  );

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
        // If latest.json isn't published yet (or offline), fall back to GitHub Releases on manual checks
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

  // Fast 250ms sync while VR Placement Edit Mode is active so sliders & settings.json update live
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

  // Auto-check GitHub mod releases for all enabled games on startup so update badges appear on the Library view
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

  const openGamePage = (gameId: string) => {
    const target = bundles.find((b) => b.game.id === gameId);
    if (target?.game.disabled) return;
    setErrorBanner(null);
    setLaunchStatus(null);
    setSelectedGameId(gameId);
    setActiveTab("library");
  };

  const backToLibrary = () => {
    setSelectedGameId(null);
    setActiveTab("library");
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
        // Ensure the game uses the recommended tag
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

    // For installed builds with a signed Tauri updater manifest, use the official signed updater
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

    // Portable builds (or fallback when latest.json isn't present): update in-place via GitHub Releases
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

  return (
    <div className="app-shell">
      {/* Top Navigation Bar */}
      <header className="topbar">
        <button className="topbar-brand" onClick={backToLibrary}>
          VR MOD LAUNCHER
        </button>

        <nav className="topbar-nav" aria-label="Main navigation">
          <button
            className={`nav-tab ${activeTab === "library" ? "active" : ""}`}
            onClick={backToLibrary}
          >
            Library
          </button>
          <button
            className={`nav-tab ${activeTab === "settings" ? "active" : ""}`}
            onClick={() => {
              setSelectedGameId(null);
              setActiveTab("settings");
            }}
          >
            Settings
          </button>
        </nav>

        <div className="topbar-right">
          {pendingUpdateVersion && (
            <button
              className="btn btn-cyan"
              style={{ padding: "5px 11px", fontSize: 12 }}
              onClick={() => {
                setSelectedGameId(null);
                setActiveTab("settings");
              }}
              title={`Launcher v${pendingUpdateVersion} is available — click to update`}
            >
              <ArrowUpCircle size={13} /> Update v{pendingUpdateVersion}
            </button>
          )}
          {(() => {
            const hudOn = perfStatus?.settings.enabled ?? false;
            const live = perfStatus?.telemetry.active ?? false;
            return (
              <button
                type="button"
                className={`status-pill ${hudOn ? "ready" : ""}`}
                style={{ cursor: "pointer", background: "transparent" }}
                disabled={busyPerfToggle}
                onClick={() => updatePerfSettings({ enabled: !hudOn })}
                title={
                  hudOn
                    ? !live && uevrConn.connected
                      ? "OpenXR Performance HUD is ON, but the layer wasn't loaded when this game booted — restart the game (OpenXR) to show it"
                      : "OpenXR Performance HUD is ON — click to hide (or press Ctrl+F11 in-game)"
                    : live
                    ? "OpenXR Performance HUD is hidden (layer in standby) — click to show live in headset"
                    : "OpenXR Performance HUD is OFF — click to enable in-headset FPS/frametime HUD"
                }
              >
                <Activity size={13} />
                {live && hudOn
                  ? `${perfStatus!.telemetry.fps.toFixed(0)} FPS • ${perfStatus!.telemetry.frameMs.toFixed(1)}ms`
                  : hudOn
                  ? "Perf HUD: ON"
                  : "Perf HUD: OFF"}
              </button>
            );
          })()}
          <div
            className={`status-pill ${
              uevrConn.connected ? "connected" : anyUevrReady ? "ready" : ""
            }`}
            title={
              uevrConn.connected
                ? `Connected to PID ${uevrConn.pid}`
                : anyUevrReady
                ? "UEVR runtime installed and ready"
                : "Download a UEVR build from any game page"
            }
          >
            <span
              className={`status-dot ${
                uevrConn.connected ? "green" : anyUevrReady ? "green" : "gray"
              }`}
            />
            {uevrConn.connected
              ? `VR Active (PID ${uevrConn.pid})`
              : anyUevrReady
              ? "UEVR Ready"
              : "UEVR Idle"}
          </div>
        </div>
      </header>

      {/* Main Viewport */}
      <main className="main-viewport">
        {/* =======================================================
            VIEW 1: LANDING PAGE (3 GAME TILES)
            ======================================================= */}
        {activeTab === "library" && !activeBundle && (
          <div className="library-view">
            {errorBanner && (
              <div className="alert alert-error" style={{ marginBottom: 16 }}>
                <AlertTriangle size={16} style={{ flexShrink: 0 }} />
                <span style={{ flex: 1 }}>{errorBanner}</span>
                <button className="btn" onClick={() => setErrorBanner(null)}>
                  Dismiss
                </button>
              </div>
            )}

            <div className="library-grid">
              {bundles.map((b) => {
                const art = getGameVisual(b.game.id);
                const isDisabled = Boolean(b.game.disabled);
                const tileModInfo = getModUpdateInfo(
                  b.modStatus,
                  modReleasesByGame[b.game.id] ?? []
                );
                return (
                  <div
                    key={b.game.id}
                    className={`game-tile ${isDisabled ? "disabled" : ""} ${
                      !isDisabled && tileModInfo.updateAvailable ? "has-update" : ""
                    }`}
                    role="button"
                    aria-disabled={isDisabled}
                    tabIndex={isDisabled ? -1 : 0}
                    onClick={() => {
                      if (!isDisabled) openGamePage(b.game.id);
                    }}
                    onKeyDown={(e) => {
                      if (!isDisabled && (e.key === "Enter" || e.key === " ")) {
                        e.preventDefault();
                        openGamePage(b.game.id);
                      }
                    }}
                  >
                    {art && (
                      <img
                        src={art.cover}
                        alt={b.game.name}
                        className="game-tile-bg"
                        draggable={false}
                      />
                    )}
                    <div className="game-tile-scrim" />

                    {/* Top status badges */}
                    <div className="game-tile-badges">
                      <div className="tile-badge-group">
                        {!isDisabled &&
                          (tileModInfo.installedVersion ? (
                            <span
                              className={`badge badge-glass ${
                                tileModInfo.status === "up_to_date"
                                  ? "badge-green"
                                  : tileModInfo.updateAvailable
                                  ? "badge-amber"
                                  : "badge-teal"
                              }`}
                            >
                              {tileModInfo.status === "up_to_date" && (
                                <CheckCircle2 size={11} />
                              )}
                              Installed {tileModInfo.installedVersion}
                            </span>
                          ) : (
                            <span className="badge badge-glass badge-neutral">
                              Mod Not Installed
                            </span>
                          ))}
                      </div>
                      <div className="tile-badge-group">
                        {isDisabled ? (
                          <span className="badge badge-glass badge-neutral">Coming Soon</span>
                        ) : (
                          <>
                            {tileModInfo.updateAvailable && tileModInfo.latestRelease && (
                              <span className="badge badge-update">
                                <ArrowUpCircle size={12} />
                                Update {tileModInfo.latestRelease.tag}
                              </span>
                            )}
                            {b.processInjected && (
                              <span className="badge badge-glass badge-green">
                                <span className="status-dot green" /> VR Active
                              </span>
                            )}
                            {b.processRunning && !b.processInjected && (
                              <span className="badge badge-glass badge-amber">
                                <span className="status-dot amber" /> Running
                              </span>
                            )}
                          </>
                        )}
                      </div>
                    </div>

                    <div className="game-tile-content">
                      <h2 className="game-tile-title">
                        {art?.tileLines ? (
                          <>
                            {art.tileLines[0]}
                            <br />
                            {art.tileLines[1]}
                          </>
                        ) : (
                          b.game.name
                        )}
                      </h2>
                      <span
                        className={`tile-cta ${isDisabled ? "tile-cta-disabled" : ""} ${
                          !isDisabled && tileModInfo.updateAvailable ? "tile-cta-update" : ""
                        }`}
                      >
                        {isDisabled
                          ? "Disabled"
                          : tileModInfo.updateAvailable && tileModInfo.latestRelease
                          ? `Update Available (${tileModInfo.latestRelease.tag})`
                          : "Configure & Launch"}
                      </span>
                    </div>
                  </div>
                );
              })}
            </div>
          </div>
        )}

        {/* =======================================================
            VIEW 2: GAME DETAIL PAGE
            ======================================================= */}
        {activeTab === "library" && activeBundle && (
          <div className="detail-view">
            <button className="back-link" onClick={backToLibrary}>
              <ChevronLeft size={16} /> Back to Library
            </button>

            {/* Hero Banner */}
            {(() => {
              const art = getGameVisual(activeBundle.game.id);
              return (
                <section className="hero-banner">
                  {art && (
                    <img
                      src={art.cover}
                      alt={activeBundle.game.name}
                      className="hero-banner-bg"
                      style={{ objectPosition: art.bannerPosition }}
                      draggable={false}
                    />
                  )}
                  <div className="hero-banner-scrim" />

                  <div className="hero-left">
                    <h1 className="hero-title">
                      {art?.tileLines ? (
                        <>
                          {art.tileLines[0]}
                          <br />
                          {art.tileLines[1]}
                        </>
                      ) : (
                        activeBundle.game.name
                      )}
                    </h1>
                    <div className="hero-badges">
                      {activeBundle.modStatus.profileExists ? (
                        <span
                          className={`badge ${
                            activeModUpdate?.status === "up_to_date"
                              ? "badge-green"
                              : activeModUpdate?.updateAvailable
                              ? "badge-amber"
                              : "badge-teal"
                          }`}
                        >
                          {activeModUpdate?.status === "up_to_date" && (
                            <CheckCircle2 size={12} />
                          )}
                          Installed: {activeBundle.modStatus.installedVersion ?? "Installed"}
                        </span>
                      ) : (
                        <span className="badge badge-amber">VR Mod Not Installed</span>
                      )}

                      {activeModUpdate?.updateAvailable && activeModUpdate.latestRelease && (
                        <span className="badge badge-update">
                          <ArrowUpCircle size={12} />
                          Update Available: {activeModUpdate.latestRelease.tag}
                        </span>
                      )}

                      {activeModUpdate?.status === "up_to_date" && (
                        <span className="badge badge-green">
                          <CheckCircle2 size={12} /> Up to Date
                        </span>
                      )}

                      {activeBundle.processInjected && (
                        <span className="badge badge-green">
                          <CheckCircle2 size={12} /> VR Active (PID {activeBundle.processPid})
                        </span>
                      )}
                      {activeBundle.processRunning && !activeBundle.processInjected && (
                        <span className="badge badge-amber">
                          <Gamepad2 size={12} /> Running (Not Injected)
                        </span>
                      )}
                    </div>
                  </div>

                  <div className="hero-right">
                    {(() => {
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
                      const showSetupBtn = needsUevr || needsMod;

                      let setupBtnLabel = "Download Recommended Setup";
                      if (busyInstall) {
                        setupBtnLabel = "Downloading...";
                      } else if ((loadingUevr || loadingMods) && !canOneClickSetup) {
                        setupBtnLabel = "Checking Releases...";
                      } else if (needsUevr && needsMod && canDownloadUevr && canDownloadMod) {
                        setupBtnLabel = "Download Recommended Setup";
                      } else if (needsUevr && canDownloadUevr) {
                        setupBtnLabel = "Download Recommended UEVR";
                      } else if (needsMod && canDownloadMod) {
                        setupBtnLabel = "Download Recommended Mod";
                      }

                      const missing: string[] = [];
                      if (!isRunningUninjected && !hasGamePath) missing.push("Game Path");
                      if (!hasUevr) missing.push("UEVR runtime");
                      if (!hasMod) missing.push("VR Mod profile");

                      const canProceed = missing.length === 0;
                      const missingHint =
                        missing.length > 0 ? `Requires ${missing.join(" & ")}` : null;

                      const showUpdateBtn =
                        !showSetupBtn &&
                        Boolean(
                          activeModUpdate?.updateAvailable && activeModUpdate.latestRelease
                        );

                      return (
                        <div className="hero-launch-stack">
                          <div className="hero-action-row">
                            {showSetupBtn && (
                              <button
                                className="btn-setup-vr"
                                disabled={busyInstall || busyLaunch || !canOneClickSetup}
                                title={
                                  canOneClickSetup
                                    ? "Download the recommended UEVR runtime and VR mod automatically"
                                    : "Waiting for GitHub release info or manual import"
                                }
                                onClick={handleDownloadRecommendedSetup}
                              >
                                <Download size={15} />
                                {setupBtnLabel}
                              </button>
                            )}
                            {showUpdateBtn && activeModUpdate?.latestRelease && (
                              <button
                                className="btn-update-vr"
                                disabled={busyInstall || busyLaunch}
                                title="Clean-replace mod files with the latest release while preserving your saved settings"
                                onClick={() =>
                                  handleInstallModRelease(activeModUpdate.latestRelease)
                                }
                              >
                                <ArrowUpCircle size={15} />
                                {busyInstall
                                  ? "Updating..."
                                  : `Update Mod (${activeModUpdate.latestRelease.tag})`}
                              </button>
                            )}
                            {isRunningUninjected ? (
                              <button
                                className="btn-launch-vr"
                                disabled={busyLaunch || busyInstall || !canProceed}
                                title={
                                  missingHint
                                    ? `${missingHint} before injecting`
                                    : "Inject UEVR into the running game"
                                }
                                onClick={handleInjectRunning}
                              >
                                {busyLaunch ? "INJECTING..." : "INJECT UEVR"}
                              </button>
                            ) : (
                              <button
                                className="btn-launch-vr"
                                disabled={busyLaunch || busyInstall || !canProceed}
                                title={
                                  missingHint
                                    ? `${missingHint} before launching`
                                    : "Launch game and inject UEVR"
                                }
                                onClick={handleLaunchVR}
                              >
                                {busyLaunch ? "LAUNCHING..." : "LAUNCH IN VR"}
                              </button>
                            )}
                          </div>
                          {missingHint && (
                            <span className="hero-launch-hint">{missingHint}</span>
                          )}
                        </div>
                      );
                    })()}
                  </div>
                </section>
              );
            })()}

            {/* Live Status / Error / Progress Banners */}
            {errorBanner && (
              <div className="alert alert-error">
                <AlertTriangle size={16} style={{ flexShrink: 0 }} />
                <span style={{ flex: 1 }}>{errorBanner}</span>
                <button className="btn" onClick={() => setErrorBanner(null)}>
                  Dismiss
                </button>
              </div>
            )}

            {downloadProg && (
              <div className="progress-banner">
                <div className="row-between">
                  <span style={{ fontWeight: 600 }}>
                    {downloadProg.stage === "downloading" &&
                      `Downloading ${downloadProg.label}...`}
                    {downloadProg.stage === "verifying" &&
                      `Verifying SHA-256 for ${downloadProg.label}...`}
                    {downloadProg.stage === "extracting" &&
                      `Extracting ${downloadProg.label}...`}
                  </span>
                  <span className="mono muted">
                    {downloadProg.total
                      ? `${formatBytes(downloadProg.downloaded)} / ${formatBytes(
                          downloadProg.total
                        )} (${progressPct}%)`
                      : downloadProg.stage}
                  </span>
                </div>
                <div className="progress-track">
                  <div
                    className="progress-fill"
                    style={{ width: `${progressPct ?? 100}%` }}
                  />
                </div>
              </div>
            )}

            {activeModUpdate?.updateAvailable &&
              activeModUpdate.latestRelease &&
              !downloadProg && (
                <div className="alert alert-update">
                  <ArrowUpCircle size={18} style={{ flexShrink: 0 }} />
                  <div className="update-banner-body">
                    <div className="update-banner-title">
                      Mod Update Available:{" "}
                      <span className="mono">{activeModUpdate.installedVersion}</span>
                      {" → "}
                      <span className="mono">{activeModUpdate.latestRelease.tag}</span>
                    </div>
                    <div className="update-banner-sub">
                      {formatShortDate(activeModUpdate.latestRelease.publishedAt) && (
                        <>
                          {formatShortDate(activeModUpdate.latestRelease.publishedAt)} •{" "}
                        </>
                      )}
                      {formatBytes(activeModUpdate.latestRelease.sizeBytes)} • Clean replace
                      removes obsolete files while preserving your saved settings.
                    </div>
                  </div>
                  <button
                    className="btn btn-cyan"
                    disabled={busyInstall || busyLaunch}
                    onClick={() => handleInstallModRelease(activeModUpdate.latestRelease)}
                  >
                    <Download size={14} />
                    {busyInstall ? "Updating..." : `Update to ${activeModUpdate.latestRelease.tag}`}
                  </button>
                </div>
              )}

            {launchStatus && !downloadProg && (
              <div className="alert alert-info">
                <Gamepad2 size={15} style={{ flexShrink: 0 }} />
                <span>{launchStatus.message}</span>
              </div>
            )}

            {/* Two-Column Core Cards: UEVR & Runtime | VR Mod Profile */}
            <div className="grid-2">
              {/* Left Card: UEVR & Runtime */}
              <section className="card">
                <div className="card-header">
                  <h2 className="card-title">UEVR &amp; Runtime</h2>
                  <div className="row">
                    {activeBundle.uevrReady ? (
                      <span className="badge badge-green">Ready</span>
                    ) : selectedUevrRelease?.installed ? (
                      <span className="badge badge-red">DLLs Missing</span>
                    ) : (
                      <span className="badge badge-amber">Not Downloaded</span>
                    )}
                    <button
                      className="btn btn-icon"
                      title="Refresh UEVR Releases"
                      onClick={loadUevrList}
                      disabled={loadingUevr}
                    >
                      <RefreshCw size={13} />
                    </button>
                  </div>
                </div>

                <div className="setting-row">
                  <span className="setting-label">Runtime</span>
                  <div className="setting-control">
                    <select
                      className="select"
                      value={selectedRuntime}
                      onChange={(e) => saveGameSettings({ selectedRuntime: e.target.value })}
                    >
                      <option value="openxr">OpenXR</option>
                      <option value="openvr">OpenVR (SteamVR)</option>
                    </select>
                  </div>
                </div>

                <div className="setting-row">
                  <span className="setting-label">Active Build</span>
                  <div className="row" style={{ flexWrap: "wrap", justifyContent: "flex-end" }}>
                    {isUsingRecommendedUevr ? (
                      <span className="badge badge-teal">
                        ★ Recommended •{" "}
                        {activeBundle.game.recommendedUevrLabel ??
                          recommendedUevrRelease?.displayName ??
                          "Default"}
                      </span>
                    ) : (
                      <span className="badge badge-neutral">
                        {formatUevrSource(
                          selectedUevrRelease?.source ?? inferUevrSource(selectedUevrTag)
                        )}{" "}
                        • {selectedUevrRelease?.displayName ?? selectedUevrTag}
                      </span>
                    )}
                  </div>
                </div>

                {uevrError && <div className="muted">{uevrError}</div>}

                <div className="row" style={{ flexWrap: "wrap" }}>
                  {isUsingRecommendedUevr && recommendedUevrRelease && !recommendedUevrRelease.dllsHealthy && (
                    <button
                      className="btn btn-cyan"
                      disabled={busyInstall || !recommendedUevrRelease.downloadUrl}
                      onClick={() => handleInstallUevr(recommendedUevrRelease, true)}
                    >
                      <Download size={14} />
                      Download Recommended UEVR ({formatBytes(recommendedUevrRelease.sizeBytes)})
                    </button>
                  )}
                  {!isUsingRecommendedUevr && (
                    <button
                      className="btn"
                      disabled={busyInstall}
                      onClick={handleUseRecommendedUevr}
                    >
                      Use Recommended
                    </button>
                  )}
                  <button
                    className="btn btn-ghost"
                    style={{ marginLeft: "auto" }}
                    onClick={() => setShowCustomUevr((v) => !v)}
                  >
                    Choose Specific Version
                    {showCustomUevr ? <ChevronUp size={14} /> : <ChevronDown size={14} />}
                  </button>
                </div>

                {showCustomUevr && (
                  <div className="subpanel">
                    <div className="setting-row">
                      <span className="setting-label">UEVR Fork</span>
                      <div className="setting-control">
                        <select
                          className="select"
                          value={uevrFork}
                          onChange={(e) => handleForkChange(e.target.value as UevrSource)}
                        >
                          <option value="praydog">Praydog (Official)</option>
                          <option value="joeyhodge">Joey Hodge Fork (UE 4.8–5.9)</option>
                        </select>
                      </div>
                    </div>

                    <div className="setting-row">
                      <span className="setting-label">Release</span>
                      <div className="setting-control">
                        <select
                          className="select"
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
                    </div>

                    {selectedUevrRelease && (
                      <div className="row" style={{ paddingTop: 2 }}>
                        <button
                          className={`btn ${
                            selectedUevrRelease.dllsHealthy ? "" : "btn-cyan"
                          }`}
                          disabled={busyInstall || !selectedUevrRelease.downloadUrl}
                          onClick={() => handleInstallUevr(selectedUevrRelease, false)}
                        >
                          <Download size={14} />
                          {selectedUevrRelease.dllsHealthy
                            ? "Reinstall Selected"
                            : `Download Selected (${formatBytes(selectedUevrRelease.sizeBytes)})`}
                        </button>
                      </div>
                    )}
                  </div>
                )}
              </section>

              {/* Right Card: VR Mod Profile */}
              <section className="card">
                <div className="card-header">
                  <h2 className="card-title">VR Mod Profile</h2>
                  <div className="row">
                    {activeModUpdate?.updateAvailable ? (
                      <span className="badge badge-update">
                        <ArrowUpCircle size={12} /> Update Available
                      </span>
                    ) : activeModUpdate?.status === "up_to_date" ? (
                      <span className="badge badge-green">
                        <CheckCircle2 size={12} /> Up to Date
                      </span>
                    ) : activeBundle.modStatus.profileExists ? (
                      <span className="badge badge-teal">Installed</span>
                    ) : (
                      <span className="badge badge-amber">Not Installed</span>
                    )}
                    {activeBundle.game.modGithubRepo && (
                      <button
                        className="btn btn-icon"
                        title="Check for Mod Updates"
                        onClick={() =>
                          loadModList(activeBundle.game.id, activeBundle.game.modGithubRepo)
                        }
                        disabled={loadingMods}
                      >
                        <RefreshCw size={13} />
                      </button>
                    )}
                  </div>
                </div>

                <div className="setting-row">
                  <span className="setting-label">Installed Version</span>
                  <div className="row" style={{ flexWrap: "wrap", justifyContent: "flex-end" }}>
                    {activeBundle.modStatus.profileExists ? (
                      <>
                        <span
                          className={`badge mono ${
                            activeModUpdate?.status === "up_to_date"
                              ? "badge-green"
                              : activeModUpdate?.updateAvailable
                              ? "badge-amber"
                              : "badge-teal"
                          }`}
                        >
                          {activeBundle.modStatus.installedVersion ?? "Installed"}
                        </span>
                        {activeBundle.modStatus.source === "local" && (
                          <span className="badge badge-neutral">Local .zip</span>
                        )}
                        {activeBundle.modStatus.source === "existing" && (
                          <span className="badge badge-neutral">Manual</span>
                        )}
                      </>
                    ) : (
                      <span className="badge badge-amber">Not Installed</span>
                    )}
                  </div>
                </div>

                {recommendedModRelease ? (
                  <div className="setting-row">
                    <span className="setting-label">Latest Release</span>
                    <div className="row" style={{ flexWrap: "wrap", justifyContent: "flex-end" }}>
                      <span className="badge badge-teal mono">
                        {recommendedModRelease.tag}
                      </span>
                      <span className="muted">
                        {formatBytes(recommendedModRelease.sizeBytes)}
                        {formatShortDate(recommendedModRelease.publishedAt)
                          ? ` • ${formatShortDate(recommendedModRelease.publishedAt)}`
                          : ""}
                      </span>
                    </div>
                  </div>
                ) : (
                  <div className="muted" style={{ padding: "4px 0" }}>
                    {loadingMods
                      ? "Checking GitHub releases..."
                      : modError
                      ? `Could not load releases: ${modError}`
                      : activeBundle.game.modGithubRepo
                      ? `No GitHub releases published yet for ${activeBundle.game.modGithubRepo}. Import a local .zip below.`
                      : "Import a local VR mod .zip package below, or configure a GitHub release repository."}
                  </div>
                )}

                <div className="row" style={{ flexWrap: "wrap" }}>
                  {recommendedModRelease &&
                    (!activeBundle.modStatus.profileExists ||
                      activeModUpdate?.updateAvailable) && (
                      <button
                        className="btn btn-cyan"
                        disabled={busyInstall}
                        onClick={() => handleInstallModRelease(recommendedModRelease)}
                      >
                        {activeBundle.modStatus.profileExists ? (
                          <ArrowUpCircle size={14} />
                        ) : (
                          <Download size={14} />
                        )}
                        {activeBundle.modStatus.profileExists
                          ? `Update to ${recommendedModRelease.tag}`
                          : `Download ${recommendedModRelease.tag}`}
                      </button>
                    )}
                  {!recommendedModRelease && (
                    <button
                      className="btn btn-cyan"
                      disabled={busyInstall}
                      onClick={() => handleImportLocalModZip(activeBundle)}
                    >
                      <Upload size={14} /> Import Local .zip
                    </button>
                  )}
                  <button
                    className="btn"
                    onClick={() => handleOpenProfile(activeBundle.game.profileFolderName)}
                  >
                    <FolderOpen size={14} /> Profile Folder
                  </button>
                  {modReleases.length > 0 && (
                    <button
                      className="btn btn-ghost"
                      style={{ marginLeft: "auto" }}
                      onClick={() => setShowCustomMod((v) => !v)}
                    >
                      Other Versions
                      {showCustomMod ? <ChevronUp size={14} /> : <ChevronDown size={14} />}
                    </button>
                  )}
                </div>

                <div className="muted" style={{ fontSize: 11.5 }}>
                  Updates perform a clean replace to remove outdated files while preserving your
                  saved mod settings.
                </div>

                {showCustomMod && modReleases.length > 0 && (
                  <div className="subpanel">
                    <div className="setting-row">
                      <span className="setting-label">Mod Version</span>
                      <div className="setting-control">
                        <select
                          className="select"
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
                    </div>
                    {selectedModRelease?.body && (
                      <div className="changelog-box">{selectedModRelease.body}</div>
                    )}
                    <div className="row" style={{ flexWrap: "wrap" }}>
                      {selectedModRelease && (
                        <button
                          className="btn btn-cyan"
                          disabled={busyInstall}
                          onClick={() => handleInstallModRelease(selectedModRelease)}
                        >
                          <Download size={14} /> Install {selectedModRelease.tag}
                        </button>
                      )}
                      <button
                        className="btn"
                        disabled={busyInstall}
                        onClick={() => handleImportLocalModZip(activeBundle)}
                      >
                        <Upload size={14} /> Import Local .zip
                      </button>
                    </div>
                  </div>
                )}
              </section>
            </div>

            {/* Bottom Full-Width Card: Game & Launch Settings */}
            <section className="card">
              <div className="card-header">
                <h2 className="card-title">Game &amp; Launch Settings</h2>
                {activeBundle.settings.installDirOverride ? (
                  <span className="badge badge-teal">Custom Path</span>
                ) : activeBundle.detectedInstallDir ? (
                  <span className="badge badge-green">Steam Auto-Detected</span>
                ) : (
                  <span className="badge badge-amber">Path Required</span>
                )}
              </div>

              <div className="setting-row">
                <span className="setting-label">Game Path</span>
                <div className="setting-control-wide">
                  <input
                    className="input mono"
                    value={activeBundle.effectiveInstallDir ?? ""}
                    placeholder="Not detected — click Browse to locate install folder..."
                    readOnly
                  />
                  <button className="btn" onClick={handleBrowseGameDir}>
                    Browse
                  </button>
                  {activeBundle.settings.installDirOverride && (
                    <button
                      className="btn"
                      title={
                        activeBundle.detectedInstallDir
                          ? "Revert to Steam auto-detected path"
                          : "Clear custom path"
                      }
                      onClick={handleResetGameDir}
                    >
                      Reset
                    </button>
                  )}
                </div>
              </div>

              <div className="setting-row">
                <span className="setting-label">Launch Arguments</span>
                <div className="setting-control-wide">
                  <input
                    className="input mono"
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
              </div>

              <div className="divider" />

              <div className="grid-2" style={{ gap: 24 }}>
                <div className="setting-row">
                  <span className="setting-label">Inject Delay (ms)</span>
                  <input
                    type="number"
                    className="input mono"
                    style={{ width: 110, textAlign: "right" }}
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

                <div className="setting-row">
                  <span className="setting-label">Nullify Built-in VR Plugins</span>
                  <PillToggle
                    label="Nullify Built-in VR Plugins"
                    checked={
                      activeBundle.settings.nullifyVrPlugins ??
                      activeBundle.game.nullifyVrPlugins
                    }
                    onChange={(next) => saveGameSettings({ nullifyVrPlugins: next })}
                  />
                </div>

                <div className="setting-row">
                  <span className="setting-label">Target Process</span>
                  <span className="mono muted">{activeBundle.game.targetProcessName}</span>
                </div>

                <div className="setting-row">
                  <span className="setting-label">Focus Game Window on Inject</span>
                  <PillToggle
                    label="Focus Game Window on Inject"
                    checked={activeBundle.settings.focusGameOnInject ?? true}
                    onChange={(next) => saveGameSettings({ focusGameOnInject: next })}
                  />
                </div>
              </div>

              {activeBundle.game.notes && (
                <div className="note-box">{activeBundle.game.notes}</div>
              )}

              {/* Collapsible Activity Log */}
              <div>
                <button
                  className="btn btn-ghost"
                  style={{ paddingLeft: 0 }}
                  onClick={() => setShowLog((v) => !v)}
                >
                  <Terminal size={13} />
                  Activity Log {logs.length > 0 ? `(${logs.length})` : ""}
                  {showLog ? <ChevronUp size={14} /> : <ChevronDown size={14} />}
                </button>
                {showLog && (
                  <div className="log-box" style={{ marginTop: 8 }}>
                    {logs.length === 0 ? (
                      <div className="muted">
                        Ready. Click &quot;LAUNCH IN VR&quot; to start the game and inject UEVR.
                      </div>
                    ) : (
                      logs.map((line, idx) => (
                        <div key={idx} className="log-line">
                          {line}
                        </div>
                      ))
                    )}
                  </div>
                )}
              </div>
            </section>
          </div>
        )}

        {/* =======================================================
            VIEW 3: GLOBAL SETTINGS TAB
            ======================================================= */}
        {activeTab === "settings" && (
          <div className="page-container">
            <h1 className="page-title">Launcher Settings</h1>

            <section className="card">
              <div className="card-header">
                <h2 className="card-title">
                  <Activity size={16} style={{ verticalAlign: "-2px", marginRight: 6 }} />
                  OpenXR Performance Monitor HUD
                </h2>
                <div className="row" style={{ gap: 8 }}>
                  {perfStatus?.telemetry.active && perfStatus?.settings.enabled ? (
                    <span className="badge badge-green">
                      <span className="status-dot green" />
                      Live • {perfStatus.telemetry.fps.toFixed(1)} FPS ({perfStatus.telemetry.graphicsApi})
                    </span>
                  ) : perfStatus?.telemetry.active ? (
                    <span className="badge badge-teal">
                      <span className="status-dot green" />
                      Standby • Layer Loaded ({perfStatus.telemetry.graphicsApi})
                    </span>
                  ) : perfStatus?.layerEnabledInRegistry ? (
                    <span className="badge badge-teal">OpenXR Layer Ready</span>
                  ) : (
                    <span className="badge badge-neutral">Layer Unregistered</span>
                  )}
                </div>
              </div>

              <div className="setting-row">
                <div>
                  <span className="setting-label">Show In-Headset Performance HUD</span>
                  <div className="muted" style={{ fontSize: 12, marginTop: 2 }}>
                    Native Rust OpenXR API layer (DX11 &amp; DX12). Works in any OpenXR runtime
                    (SteamVR, Meta, Virtual Desktop VDXR, WMR). Press{" "}
                    <span className="mono">Ctrl+F11</span> in-game to toggle visibility live.
                  </div>
                </div>
                <PillToggle
                  label="Show In-Headset Performance HUD"
                  checked={perfStatus?.settings.enabled ?? false}
                  onChange={(next) => updatePerfSettings({ enabled: next })}
                />
              </div>

              <div className="setting-row" style={{ marginTop: 4 }}>
                <div>
                  <span className="setting-label">Keep OpenXR Layer Loaded (Standby)</span>
                  <div className="muted" style={{ fontSize: 12, marginTop: 2 }}>
                    Keeps the layer registered in standby (~0% overhead while hidden) so you can
                    toggle the HUD on mid-game even if you booted with it off. Turn off to
                    completely unregister from OpenXR.
                  </div>
                </div>
                <PillToggle
                  label="Keep OpenXR Layer Loaded"
                  checked={perfStatus?.settings.layerEnabled ?? true}
                  onChange={(next) => updatePerfSettings({ layerEnabled: next })}
                />
              </div>

              {perfStatus?.settings.enabled &&
                uevrConn.connected &&
                !perfStatus?.telemetry.active && (
                  <div
                    className="subpanel"
                    style={{
                      marginTop: 8,
                      borderColor: "rgba(245, 158, 11, 0.45)",
                      background: "rgba(245, 158, 11, 0.08)",
                      fontSize: 12,
                      color: "#fbbf24",
                    }}
                  >
                    <strong>Restart game to show HUD:</strong> The OpenXR layer was not loaded
                    when this game booted (or the game is running in OpenVR mode). Restart the game
                    in OpenXR mode to activate it.
                  </div>
                )}

              <div className="divider" />

              <div className="grid-2" style={{ gap: 20 }}>
                <div className="setting-row">
                  <span className="setting-label">Attach To</span>
                  <select
                    className="select"
                    style={{ width: 170 }}
                    value={perfStatus?.settings.anchor ?? "head"}
                    onChange={(e) =>
                      updatePerfSettings({ anchor: e.target.value as HudAnchor })
                    }
                  >
                    <option value="head">Headset (View)</option>
                    <option value="left-controller">Left Controller</option>
                    <option value="right-controller">Right Controller</option>
                  </select>
                </div>

                {(perfStatus?.settings.anchor ?? "head") !== "head" && (
                  <div className="setting-row">
                    <span className="setting-label">Always Face Headset</span>
                    <PillToggle
                      label="Always Face Headset"
                      checked={perfStatus?.settings.ctrlFaceHead ?? false}
                      onChange={(next) => updatePerfSettings({ ctrlFaceHead: next })}
                    />
                  </div>
                )}

                <div className="setting-row">
                  <span className="setting-label">Display Mode</span>
                  <select
                    className="select"
                    style={{ width: 170 }}
                    value={
                      perfStatus?.settings.displayMode ??
                      (perfStatus?.settings.compactMode ? "compact" : "full")
                    }
                    onChange={(e) => {
                      const mode = e.target.value as HudDisplayMode;
                      updatePerfSettings({
                        displayMode: mode,
                        compactMode: mode === "compact",
                      });
                    }}
                  >
                    <option value="full">Full Dashboard</option>
                    <option value="compact">Compact Bar</option>
                    <option value="fps-only">FPS Only</option>
                  </select>
                </div>

                <div className="setting-row">
                  <span className="setting-label">
                    HUD Scale ({perfStatus?.settings.scalePct ?? 100}%)
                  </span>
                  <input
                    type="range"
                    min={50}
                    max={200}
                    step={5}
                    value={perfStatus?.settings.scalePct ?? 100}
                    onChange={(e) =>
                      updatePerfSettings({ scalePct: Number(e.target.value) })
                    }
                    style={{ width: 160 }}
                  />
                </div>

                <div className="setting-row">
                  <span className="setting-label">
                    Backdrop Opacity ({perfStatus?.settings.opacityPct ?? 85}%)
                  </span>
                  <input
                    type="range"
                    min={20}
                    max={100}
                    step={5}
                    value={perfStatus?.settings.opacityPct ?? 85}
                    onChange={(e) =>
                      updatePerfSettings({ opacityPct: Number(e.target.value) })
                    }
                    style={{ width: 160 }}
                  />
                </div>
              </div>

              <div className="divider" />

              <div className="setting-row">
                <div>
                  <span className="setting-label">Show in Recordings &amp; Desktop Mirror</span>
                  <div className="muted" style={{ fontSize: 12, marginTop: 2 }}>
                    Composites the HUD onto the game&apos;s desktop window (DX11 &amp; DX12) so it
                    appears in NVIDIA Overlay and OBS recordings. Toggles live mid-game.
                  </div>
                </div>
                <PillToggle
                  label="Show in Recordings and Desktop Mirror"
                  checked={perfStatus?.settings.showInRecordings ?? false}
                  onChange={(next) => updatePerfSettings({ showInRecordings: next })}
                />
              </div>

              {(perfStatus?.settings.showInRecordings ?? false) && (
                <div className="setting-row" style={{ marginTop: 10 }}>
                  <span className="setting-label">Recording Overlay Corner</span>
                  <select
                    className="select"
                    style={{ width: 170 }}
                    value={perfStatus?.settings.recordingCorner ?? "top-left"}
                    onChange={(e) =>
                      updatePerfSettings({
                        recordingCorner: e.target.value as RecordingCorner,
                      })
                    }
                  >
                    <option value="top-left">Top Left</option>
                    <option value="top-right">Top Right</option>
                    <option value="bottom-left">Bottom Left</option>
                    <option value="bottom-right">Bottom Right</option>
                  </select>
                </div>
              )}

              {(perfStatus?.settings.anchor ?? "head") === "head" && (
                <FovPositionPad
                  offsetXMm={perfStatus?.settings.headOffsetXMm ?? DEFAULT_HEAD_OFFSET_X_MM}
                  offsetYMm={perfStatus?.settings.headOffsetYMm ?? DEFAULT_HEAD_OFFSET_Y_MM}
                  scalePct={perfStatus?.settings.scalePct ?? 100}
                  opacityPct={perfStatus?.settings.opacityPct ?? 85}
                  displayMode={
                    perfStatus?.settings.displayMode ??
                    (perfStatus?.settings.compactMode ? "compact" : "full")
                  }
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
              )}

              {(perfStatus?.settings.anchor === "left-controller" ||
                perfStatus?.settings.anchor === "right-controller") && (() => {
                const isLeft = perfStatus.settings.anchor === "left-controller";
                const handSign = isLeft ? 1 : -1;
                const handLabel = isLeft ? "Left Controller" : "Right Controller";
                const otherHandLabel = isLeft ? "Right" : "Left";
                const detected = isLeft
                  ? perfStatus.telemetry.leftControllerDetected
                  : perfStatus.telemetry.rightControllerDetected;
                const tracked = isLeft
                  ? perfStatus.telemetry.leftControllerTracked
                  : perfStatus.telemetry.rightControllerTracked;
                const editModeActive = perfStatus.telemetry.editModeActive;
                const editGrabbing = perfStatus.telemetry.editGrabbing;
                const faceHead = perfStatus.settings.ctrlFaceHead ?? false;
                const oxMm = perfStatus.settings.ctrlOffsetXMm ?? 0;
                const oyMm = perfStatus.settings.ctrlOffsetYMm ?? 70;
                const ozMm = perfStatus.settings.ctrlOffsetZMm ?? 40;
                const pitchDeg = perfStatus.settings.ctrlRotPitchDeg ?? -30;
                const yawDeg = perfStatus.settings.ctrlRotYawDeg ?? 0;
                const rollDeg = perfStatus.settings.ctrlRotRollDeg ?? 0;

                const fmtCm = (mm: number) =>
                  `${mm >= 0 ? "+" : ""}${(mm / 10).toFixed(1)} cm`;
                const fmtDeg = (deg: number) =>
                  `${deg >= 0 ? "+" : ""}${deg}°`;

                return (
                  <div className="subpanel" style={{ marginTop: 12, gap: 12 }}>
                    <div
                      className="row"
                      style={{ justifyContent: "space-between", flexWrap: "wrap", gap: 8 }}
                    >
                      <div>
                        <span className="setting-label" style={{ fontSize: 13 }}>
                          {handLabel} Relative Placement
                        </span>
                        <div className="muted" style={{ fontSize: 11.5, marginTop: 2 }}>
                          Use VR Edit Mode to grab &amp; position directly in-headset, or fine-tune below.
                        </div>
                      </div>
                      <div className="row" style={{ gap: 8, flexWrap: "wrap" }}>
                        {perfStatus.telemetry.active && (
                          <span
                            className={`badge ${
                              editGrabbing
                                ? "badge-teal"
                                : tracked
                                ? "badge-green"
                                : detected
                                ? "badge-amber"
                                : "badge-neutral"
                            }`}
                          >
                            <span
                              className={`status-dot ${
                                editGrabbing
                                  ? "green"
                                  : tracked
                                  ? "green"
                                  : detected
                                  ? "amber"
                                  : ""
                              }`}
                            />
                            {editGrabbing
                              ? "Grabbing in VR..."
                              : tracked
                              ? `${handLabel} Tracked`
                              : detected
                              ? `${handLabel} Detected (Idle)`
                              : "Waiting for Controller..."}
                          </span>
                        )}
                        <button
                          type="button"
                          className={`btn btn-sm ${
                            editModeActive ? "btn-primary" : "btn-secondary"
                          }`}
                          onClick={() => togglePerfEditMode(!editModeActive)}
                        >
                          {editModeActive ? "Done Editing (Save)" : "Edit Placement in VR"}
                        </button>
                      </div>
                    </div>

                    {editModeActive && (
                      <div
                        style={{
                          padding: "10px 12px",
                          borderRadius: 8,
                          background: editGrabbing
                            ? "rgba(56, 189, 248, 0.14)"
                            : "rgba(245, 158, 11, 0.12)",
                          border: `1px solid ${
                            editGrabbing
                              ? "rgba(56, 189, 248, 0.45)"
                              : "rgba(245, 158, 11, 0.4)"
                          }`,
                          fontSize: 12,
                          lineHeight: 1.45,
                        }}
                      >
                        <strong>
                          {editGrabbing
                            ? `Grabbing HUD with ${otherHandLabel} Controller — release to lock`
                            : "VR Placement Edit Mode Active"}
                        </strong>
                        <div className="muted" style={{ marginTop: 3 }}>
                          Put on your headset and hold the{" "}
                          <strong>{otherHandLabel} Grip or Trigger</strong> to grab, move, and
                          rotate the HUD anywhere relative to your{" "}
                          <strong>{handLabel}</strong>. Release to lock — placement saves
                          automatically. Click <strong>Done Editing</strong> when finished.
                        </div>
                      </div>
                    )}

                    <div className="row" style={{ gap: 6, flexWrap: "wrap" }}>
                      <button
                        type="button"
                        className="btn btn-secondary btn-sm"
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
                        Above Controller
                      </button>
                      <button
                        type="button"
                        className="btn btn-secondary btn-sm"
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
                        Inner Wrist (Watch)
                      </button>
                      <button
                        type="button"
                        className="btn btn-secondary btn-sm"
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
                        Top of Wrist
                      </button>
                      <button
                        type="button"
                        className="btn btn-secondary btn-sm"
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
                        Side Floating (Face Head)
                      </button>
                      <button
                        type="button"
                        className="btn btn-ghost btn-sm"
                        title="Reset controller placement to default"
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
                        <RotateCcw size={13} />
                        Reset
                      </button>
                    </div>

                    <div className="grid-2" style={{ gap: 14 }}>
                      <div className="setting-row">
                        <span className="setting-label">
                          X — Left / Right{" "}
                          <span className="mono muted">({fmtCm(oxMm)})</span>
                        </span>
                        <input
                          type="range"
                          min={-250}
                          max={250}
                          step={5}
                          value={oxMm}
                          onChange={(e) =>
                            updatePerfSettings({ ctrlOffsetXMm: Number(e.target.value) })
                          }
                          style={{ width: 150 }}
                        />
                      </div>

                      <div className="setting-row" style={{ opacity: faceHead ? 0.45 : 1 }}>
                        <span className="setting-label">
                          Pitch — Tilt{" "}
                          <span className="mono muted">({fmtDeg(pitchDeg)})</span>
                        </span>
                        <input
                          type="range"
                          min={-180}
                          max={180}
                          step={5}
                          disabled={faceHead}
                          value={pitchDeg}
                          onChange={(e) =>
                            updatePerfSettings({ ctrlRotPitchDeg: Number(e.target.value) })
                          }
                          style={{ width: 150 }}
                        />
                      </div>

                      <div className="setting-row">
                        <span className="setting-label">
                          Y — Down / Up{" "}
                          <span className="mono muted">({fmtCm(oyMm)})</span>
                        </span>
                        <input
                          type="range"
                          min={-250}
                          max={250}
                          step={5}
                          value={oyMm}
                          onChange={(e) =>
                            updatePerfSettings({ ctrlOffsetYMm: Number(e.target.value) })
                          }
                          style={{ width: 150 }}
                        />
                      </div>

                      <div className="setting-row" style={{ opacity: faceHead ? 0.45 : 1 }}>
                        <span className="setting-label">
                          Yaw — Turn{" "}
                          <span className="mono muted">({fmtDeg(yawDeg)})</span>
                        </span>
                        <input
                          type="range"
                          min={-180}
                          max={180}
                          step={5}
                          disabled={faceHead}
                          value={yawDeg}
                          onChange={(e) =>
                            updatePerfSettings({ ctrlRotYawDeg: Number(e.target.value) })
                          }
                          style={{ width: 150 }}
                        />
                      </div>

                      <div className="setting-row">
                        <span className="setting-label">
                          Z — Fwd / Wrist{" "}
                          <span className="mono muted">({fmtCm(ozMm)})</span>
                        </span>
                        <input
                          type="range"
                          min={-250}
                          max={250}
                          step={5}
                          value={ozMm}
                          onChange={(e) =>
                            updatePerfSettings({ ctrlOffsetZMm: Number(e.target.value) })
                          }
                          style={{ width: 150 }}
                        />
                      </div>

                      <div className="setting-row" style={{ opacity: faceHead ? 0.45 : 1 }}>
                        <span className="setting-label">
                          Roll — Twist{" "}
                          <span className="mono muted">({fmtDeg(rollDeg)})</span>
                        </span>
                        <input
                          type="range"
                          min={-180}
                          max={180}
                          step={5}
                          disabled={faceHead}
                          value={rollDeg}
                          onChange={(e) =>
                            updatePerfSettings({ ctrlRotRollDeg: Number(e.target.value) })
                          }
                          style={{ width: 150 }}
                        />
                      </div>
                    </div>
                  </div>
                );
              })()}

              {perfStatus?.telemetry.active && perfStatus?.settings.enabled && (
                <div className="subpanel" style={{ marginTop: 8, gap: 8 }}>
                  <div
                    className="row"
                    style={{ justifyContent: "space-between", flexWrap: "wrap", gap: 12 }}
                  >
                    <span className="mono">
                      <strong>{perfStatus.telemetry.fps.toFixed(0)} FPS</strong> (Avg{" "}
                      {perfStatus.telemetry.fpsAvg.toFixed(0)} • P95{" "}
                      {perfStatus.telemetry.fpsP95.toFixed(0)} • P99{" "}
                      {perfStatus.telemetry.fpsP99.toFixed(0)})
                    </span>
                    <span className="mono muted">
                      GPU {perfStatus.telemetry.gpuMs.toFixed(1)} ms
                    </span>
                    <span className="mono muted">
                      CPU {perfStatus.telemetry.cpuRenderMs.toFixed(1)} /{" "}
                      {perfStatus.telemetry.cpuMs.toFixed(1)} ms
                    </span>
                    <span className="mono muted">
                      Headroom {perfStatus.telemetry.headroomPct}%
                    </span>
                  </div>
                  <div
                    className="row"
                    style={{ justifyContent: "space-between", flexWrap: "wrap", gap: 12 }}
                  >
                    <span className="mono muted">
                      GPU Temp{" "}
                      {perfStatus.telemetry.gpuTempC !== null
                        ? `${perfStatus.telemetry.gpuTempC}°C`
                        : "--"}
                    </span>
                    <span className="mono muted">
                      GPU Load{" "}
                      {perfStatus.telemetry.gpuLoadPct !== null
                        ? `${perfStatus.telemetry.gpuLoadPct}%`
                        : "--"}
                    </span>
                    <span className="mono muted">
                      VRAM{" "}
                      {perfStatus.telemetry.vramPct !== null
                        ? `${perfStatus.telemetry.vramPct}% (${(
                            perfStatus.telemetry.vramUsedMb / 1024
                          ).toFixed(1)}/${(perfStatus.telemetry.vramTotalMb / 1024).toFixed(
                            1
                          )} GB)`
                        : "--"}
                    </span>
                    <span className="mono muted">
                      CPU {perfStatus.telemetry.cpuLoadPct}% (Peak Core{" "}
                      {perfStatus.telemetry.maxCoreLoadPct}%)
                    </span>
                  </div>
                </div>
              )}
            </section>

            <section className="card">
              <div className="card-header">
                <h2 className="card-title">Launcher Updates &amp; Versions</h2>
                <div className="row" style={{ gap: 8 }}>
                  <span className="badge badge-neutral mono">
                    v{launcherInfo?.version ?? "0.1.3"}
                  </span>
                  {launcherInfo && (
                    <span
                      className={`badge ${
                        launcherInfo.installMode === "installed"
                          ? "badge-green"
                          : launcherInfo.installMode === "portable"
                          ? "badge-teal"
                          : "badge-amber"
                      }`}
                      title={
                        launcherInfo.installMode === "installed"
                          ? "Installed edition — uses signed Tauri in-app updates"
                          : launcherInfo.installMode === "portable"
                          ? "Portable edition — updates replace the standalone .exe in place"
                          : "Development build"
                      }
                    >
                      {launcherInfo.installMode === "installed"
                        ? "Installed"
                        : launcherInfo.installMode === "portable"
                        ? "Portable"
                        : "Dev Build"}
                    </span>
                  )}
                </div>
              </div>

              {launcherUpdateError && (
                <div className="alert alert-error">
                  <AlertTriangle size={15} style={{ flexShrink: 0 }} />
                  <span style={{ flex: 1 }}>{launcherUpdateError}</span>
                  <button className="btn" onClick={() => setLauncherUpdateError(null)}>
                    Dismiss
                  </button>
                </div>
              )}

              {downloadProg?.id === "launcher:update" && (
                <div className="subpanel" style={{ gap: 6 }}>
                  <div className="row" style={{ justifyContent: "space-between", fontSize: 12 }}>
                    <span>
                      {downloadProg.stage === "verifying"
                        ? `Verifying checksum for ${downloadProg.label}...`
                        : downloadProg.stage === "extracting"
                        ? `Installing ${downloadProg.label}...`
                        : `Downloading ${downloadProg.label}...`}
                    </span>
                    <span className="mono muted">
                      {progressPct !== null
                        ? `${progressPct}% (${formatBytes(downloadProg.downloaded)} / ${formatBytes(
                            downloadProg.total ?? 0
                          )})`
                        : downloadProg.downloaded > 0
                        ? formatBytes(downloadProg.downloaded)
                        : ""}
                    </span>
                  </div>
                  <div className="progress-track">
                    <div
                      className="progress-fill"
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

              {pendingUpdateVersion ? (
                <div className="subpanel">
                  <div className="row" style={{ justifyContent: "space-between", flexWrap: "wrap" }}>
                    <div className="row" style={{ gap: 8 }}>
                      <ArrowUpCircle size={16} />
                      <strong>New version available: v{pendingUpdateVersion}</strong>
                      {pendingUpdateDate && (
                        <span className="muted" style={{ fontSize: 12 }}>
                          • {formatShortDate(pendingUpdateDate)}
                        </span>
                      )}
                    </div>
                    <button
                      className="btn btn-cyan"
                      disabled={installingLauncherUpdate}
                      onClick={handleInstallLatestLauncherUpdate}
                    >
                      <Download size={14} />
                      {installingLauncherUpdate
                        ? "Updating..."
                        : `Update to v${pendingUpdateVersion}`}
                    </button>
                  </div>
                  {pendingUpdateNotes && (
                    <div className="changelog-box">{pendingUpdateNotes}</div>
                  )}
                </div>
              ) : (
                <div className="setting-row">
                  <span className="setting-label">
                    {launcherUpdateStatus ?? "Updates are downloaded directly from GitHub Releases."}
                  </span>
                </div>
              )}

              <div className="row" style={{ flexWrap: "wrap", gap: 8 }}>
                <button
                  className="btn"
                  disabled={checkingLauncherUpdate || installingLauncherUpdate}
                  onClick={() => checkForLauncherUpdate(false)}
                >
                  <RefreshCw size={14} />
                  {checkingLauncherUpdate ? "Checking..." : "Check for Updates"}
                </button>
                <button
                  className="btn btn-ghost"
                  style={{ marginLeft: "auto" }}
                  onClick={handleToggleLauncherHistory}
                >
                  <RotateCcw size={14} />
                  Previous Versions &amp; Rollback
                  {showLauncherHistory ? <ChevronUp size={14} /> : <ChevronDown size={14} />}
                </button>
              </div>

              {showLauncherHistory && (
                <div className="subpanel">
                  <div className="row" style={{ justifyContent: "space-between" }}>
                    <span className="muted" style={{ fontSize: 12 }}>
                      Switch to any version still available on GitHub Releases (
                      {launcherInfo?.repo ?? "chesjon/VRModLauncher"}).
                    </span>
                    <button
                      className="btn btn-ghost"
                      disabled={loadingLauncherReleases || installingLauncherUpdate}
                      onClick={() => loadLauncherReleases()}
                    >
                      <RefreshCw size={13} /> Refresh
                    </button>
                  </div>

                  {launcherReleasesError && (
                    <div className="alert alert-error">
                      <AlertTriangle size={14} style={{ flexShrink: 0 }} />
                      <span>{launcherReleasesError}</span>
                    </div>
                  )}

                  {loadingLauncherReleases ? (
                    <div className="muted" style={{ fontSize: 12 }}>
                      Loading releases from GitHub...
                    </div>
                  ) : launcherReleases.length === 0 ? (
                    <div className="muted" style={{ fontSize: 12 }}>
                      No downloadable releases found.
                    </div>
                  ) : (
                    <>
                      <div className="setting-row">
                        <span className="setting-label">Target Version</span>
                        <div className="setting-control">
                          <select
                            className="select"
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
                                  {r.publishedAt ? ` • ${formatShortDate(r.publishedAt)}` : ""}
                                  {size > 0 ? ` (${formatBytes(size)})` : ""}
                                </option>
                              );
                            })}
                          </select>
                        </div>
                      </div>

                      {selectedLauncherRelease?.body && (
                        <div className="changelog-box">{selectedLauncherRelease.body}</div>
                      )}

                      {selectedLauncherRelease && (() => {
                        const isCurrent =
                          selectedLauncherRelease.version === launcherInfo?.version;
                        const curSem = parseSemver(launcherInfo?.version);
                        const selSem = parseSemver(selectedLauncherRelease.version);
                        const isDowngrade =
                          Boolean(curSem && selSem && compareSemver(selSem, curSem) < 0);
                        const actionLabel = isCurrent
                          ? `Reinstall ${selectedLauncherRelease.tag}`
                          : isDowngrade
                          ? `Roll Back to ${selectedLauncherRelease.tag}`
                          : `Install ${selectedLauncherRelease.tag}`;

                        return (
                          <div className="row" style={{ flexWrap: "wrap", gap: 8 }}>
                            {confirmRollbackTag === selectedLauncherRelease.tag ? (
                              <>
                                <button
                                  className="btn btn-warning"
                                  disabled={installingLauncherUpdate}
                                  onClick={() =>
                                    handleInstallSpecificLauncherRelease(selectedLauncherRelease)
                                  }
                                >
                                  <RotateCcw size={14} /> Confirm {actionLabel}
                                </button>
                                <button
                                  className="btn"
                                  disabled={installingLauncherUpdate}
                                  onClick={() => setConfirmRollbackTag(null)}
                                >
                                  Cancel
                                </button>
                                <span className="muted" style={{ fontSize: 11.5 }}>
                                  The launcher will download, verify SHA-256, install, and restart.
                                </span>
                              </>
                            ) : (
                              <button
                                className={isDowngrade ? "btn btn-warning" : "btn btn-cyan"}
                                disabled={installingLauncherUpdate}
                                onClick={() =>
                                  setConfirmRollbackTag(selectedLauncherRelease.tag)
                                }
                              >
                                {isDowngrade ? <RotateCcw size={14} /> : <Download size={14} />}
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
            </section>

            <section className="card">
              <div className="card-header">
                <h2 className="card-title">System &amp; UEVR</h2>
                {isAdmin ? (
                  <span className="badge badge-green">
                    <Shield size={12} /> Running as Administrator
                  </span>
                ) : (
                  <button className="btn btn-warning" onClick={handleRestartAsAdmin}>
                    <Shield size={13} /> Restart as Admin
                  </button>
                )}
              </div>

              <div className="setting-row">
                <span className="setting-label">Custom UEVR Directory (Fallback)</span>
                <div className="setting-control-wide">
                  <input
                    className="input mono"
                    value={appSettings?.customUevrDir ?? ""}
                    placeholder="Optional — uses managed UEVR downloads by default"
                    readOnly
                  />
                  <button className="btn" onClick={handleBrowseCustomUevrDir}>
                    Browse
                  </button>
                  {appSettings?.customUevrDir && (
                    <button className="btn" onClick={handleClearCustomUevrDir}>
                      Clear
                    </button>
                  )}
                </div>
              </div>

              <div className="setting-row">
                <span className="setting-label">Launcher Data &amp; Custom Catalog</span>
                <button className="btn" onClick={handleOpenAppData}>
                  <FolderOpen size={14} /> Open AppData Folder
                </button>
              </div>
            </section>

            <section className="card">
              <div className="card-header">
                <h2 className="card-title">Activity Log</h2>
                <button className="btn" onClick={() => setLogs([])}>
                  Clear Log
                </button>
              </div>
              <div className="log-box" style={{ maxHeight: 240 }}>
                {logs.length === 0 ? (
                  <div className="muted">No activity recorded yet.</div>
                ) : (
                  logs.map((line, idx) => (
                    <div key={idx} className="log-line">
                      {line}
                    </div>
                  ))
                )}
              </div>
            </section>
          </div>
        )}
      </main>

      {/* Bottom Footer Bar */}
      <footer className="footer-bar">
        <div className="row" style={{ gap: 14 }}>
          <button
            className="footer-btn"
            onClick={handleOpenAppData}
            title="Open VRLauncher folder to customize games.json"
          >
            <Plus size={14} /> Add Game
          </button>
          {!isAdmin && (
            <button className="footer-btn" onClick={handleRestartAsAdmin}>
              <Shield size={13} /> Run as Admin
            </button>
          )}
        </div>
        <span>v{launcherInfo?.version ?? "0.1.3"}</span>
      </footer>
    </div>
  );
}
