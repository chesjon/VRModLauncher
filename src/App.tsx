import { useCallback, useEffect, useMemo, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { open } from "@tauri-apps/plugin-dialog";
import {
  AlertTriangle,
  CheckCircle2,
  ChevronDown,
  ChevronLeft,
  ChevronUp,
  Download,
  FolderOpen,
  Gamepad2,
  Plus,
  RefreshCw,
  Shield,
  Terminal,
  Upload,
} from "lucide-react";
import type {
  AppSettings,
  DownloadProgress,
  GameStatusBundle,
  LaunchEvent,
  ModReleaseInfo,
  UevrConnectionState,
  UevrReleaseInfo,
  UevrSource,
  UserGameSettings,
} from "./types";
import { getGameVisual } from "./gameArt";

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

  const [modReleases, setModReleases] = useState<ModReleaseInfo[]>([]);
  const [selectedModTag, setSelectedModTag] = useState<string>("");
  const [loadingMods, setLoadingMods] = useState(false);
  const [modError, setModError] = useState<string | null>(null);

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

  const loadModList = useCallback(async (repo: string | null) => {
    if (!repo) {
      setModReleases([]);
      setSelectedModTag("");
      setModError(null);
      return;
    }
    setLoadingMods(true);
    setModError(null);
    try {
      const list = await invoke<ModReleaseInfo[]>("get_mod_releases", { repo });
      setModReleases(list);
      setSelectedModTag(list[0]?.tag ?? "");
    } catch (e) {
      setModError(String(e));
      setModReleases([]);
      setSelectedModTag("");
    } finally {
      setLoadingMods(false);
    }
  }, []);

  // Initial load + event listeners + live polling
  useEffect(() => {
    refreshState();
    loadUevrList();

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
  }, [refreshState, loadUevrList, addLog]);

  useEffect(() => {
    if (activeBundle) {
      loadModList(activeBundle.game.modGithubRepo);
      const effectiveTag =
        activeBundle.settings.selectedUevrTag ??
        activeBundle.game.recommendedUevrTag ??
        "";
      setUevrFork(inferUevrSource(effectiveTag));
      setShowCustomUevr(false);
      setShowCustomMod(false);
    }
  }, [activeBundle?.game.id, activeBundle?.game.modGithubRepo, loadModList]);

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

  const recommendedModRelease = useMemo(
    () => modReleases.find((m) => !m.prerelease) ?? modReleases[0] ?? null,
    [modReleases]
  );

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
      addLog(`Mod ${rel.tag} installed into ${activeBundle.game.profileFolderName}!`);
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
          setModReleases(freshMods);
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
                return (
                  <div
                    key={b.game.id}
                    className={`game-tile ${isDisabled ? "disabled" : ""}`}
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

                    {/* Top status badges (only shown when relevant) */}
                    <div className="game-tile-badges">
                      <div>
                        {!isDisabled &&
                          b.modStatus.profileExists &&
                          b.modStatus.installedVersion && (
                            <span className="badge badge-teal">
                              Mod {b.modStatus.installedVersion}
                            </span>
                          )}
                      </div>
                      <div>
                        {isDisabled ? (
                          <span className="badge badge-neutral">Coming Soon</span>
                        ) : (
                          <>
                            {b.processInjected && (
                              <span className="badge badge-green">
                                <span className="status-dot green" /> VR Active
                              </span>
                            )}
                            {b.processRunning && !b.processInjected && (
                              <span className="badge badge-amber">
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
                      <span className={`tile-cta ${isDisabled ? "tile-cta-disabled" : ""}`}>
                        {isDisabled ? "Disabled" : "Configure & Launch"}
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
                        <span className="badge badge-teal">
                          VR Mod {activeBundle.modStatus.installedVersion ?? "Installed"}
                        </span>
                      ) : (
                        <span className="badge badge-amber">VR Mod Not Installed</span>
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
                    {activeBundle.modStatus.profileExists ? (
                      <span className="badge badge-teal">
                        {activeBundle.modStatus.installedVersion ?? "Installed"}
                      </span>
                    ) : (
                      <span className="badge badge-amber">Not Installed</span>
                    )}
                    {activeBundle.game.modGithubRepo && (
                      <button
                        className="btn btn-icon"
                        title="Refresh Mod Releases"
                        onClick={() => loadModList(activeBundle.game.modGithubRepo)}
                        disabled={loadingMods}
                      >
                        <RefreshCw size={13} />
                      </button>
                    )}
                  </div>
                </div>

                {recommendedModRelease ? (
                  <div className="setting-row">
                    <span className="setting-label">Recommended Version</span>
                    <span className="badge badge-teal">
                      {recommendedModRelease.tag} ({formatBytes(recommendedModRelease.sizeBytes)})
                    </span>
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
                      activeBundle.modStatus.installedVersion !== recommendedModRelease.tag) && (
                      <button
                        className="btn btn-cyan"
                        disabled={busyInstall}
                        onClick={() => handleInstallModRelease(recommendedModRelease)}
                      >
                        <Download size={14} />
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
        <span>v0.1.0</span>
      </footer>
    </div>
  );
}
