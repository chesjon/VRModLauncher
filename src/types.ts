export interface GameDefinition {
  id: string;
  name: string;
  subtitle: string;
  steamAppId: number | null;
  steamFolderName: string | null;
  launchExeRelative: string;
  launchArgs: string[];
  targetProcessName: string;
  profileFolderName: string;
  modGithubRepo: string | null;
  recommendedUevrTag: string | null;
  recommendedUevrLabel: string | null;
  disabled: boolean;
  nullifyVrPlugins: boolean;
  defaultRuntime: string;
  injectDelayMs: number;
  preservedProfileFiles: string[];
  notes: string | null;
}

export interface UserGameSettings {
  installDirOverride: string | null;
  selectedRuntime: string | null;
  selectedUevrTag: string | null;
  customLaunchArgs: string | null;
  injectDelayMs: number | null;
  nullifyVrPlugins: boolean | null;
  focusGameOnInject: boolean | null;
}

export type HudAnchor = "head" | "left-controller" | "right-controller";

export type HudDisplayMode = "full" | "compact" | "fps-only";

export type RecordingCorner =
  | "top-left"
  | "top-right"
  | "bottom-left"
  | "bottom-right";

export type HudPosition =
  | "top-left"
  | "top-center"
  | "top-right"
  | "bottom-left"
  | "bottom-center"
  | "bottom-right";

export interface PerfMonitorSettings {
  layerEnabled: boolean;
  enabled: boolean;
  anchor: HudAnchor;
  position: HudPosition;
  headOffsetXMm: number;
  headOffsetYMm: number;
  compactMode: boolean;
  displayMode: HudDisplayMode;
  scalePct: number;
  opacityPct: number;
  showInRecordings: boolean;
  recordingCorner: RecordingCorner;
  ctrlOffsetXMm: number;
  ctrlOffsetYMm: number;
  ctrlOffsetZMm: number;
  ctrlRotPitchDeg: number;
  ctrlRotYawDeg: number;
  ctrlRotRollDeg: number;
  ctrlFaceHead: boolean;
}

export interface PerfTelemetry {
  active: boolean;
  pid: number;
  graphicsApi: string;
  fps: number;
  fpsAvg: number;
  fpsP95: number;
  fpsP99: number;
  fpsP999: number;
  frameMs: number;
  gpuMs: number;
  cpuMs: number;
  cpuRenderMs: number;
  waitMs: number;
  displayHz: number;
  headroomPct: number;
  droppedFrames: number;
  totalFrames: number;
  gpuTempC: number | null;
  gpuLoadPct: number | null;
  vramPct: number | null;
  vramUsedMb: number;
  vramTotalMb: number;
  cpuLoadPct: number;
  maxCoreLoadPct: number;
  leftControllerDetected: boolean;
  leftControllerTracked: boolean;
  rightControllerDetected: boolean;
  rightControllerTracked: boolean;
  editModeActive: boolean;
  editGrabReady: boolean;
  editGrabbing: boolean;
}

export interface PerfMonitorStatus {
  installed: boolean;
  registered: boolean;
  layerEnabledInRegistry: boolean;
  manifestPath: string;
  settings: PerfMonitorSettings;
  telemetry: PerfTelemetry;
}

export interface AppSettings {
  games: Record<string, UserGameSettings>;
  customUevrDir: string | null;
  perfMonitor?: PerfMonitorSettings;
}

export interface InstalledModStatus {
  profileDir: string;
  profileExists: boolean;
  installedVersion: string | null;
  source: string | null;
  installedAt: string | null;
}

export interface GameStatusBundle {
  game: GameDefinition;
  detectedInstallDir: string | null;
  effectiveInstallDir: string | null;
  settings: UserGameSettings;
  modStatus: InstalledModStatus;
  uevrReady: boolean;
  processRunning: boolean;
  processPid: number | null;
  processInjected: boolean;
}

export type UevrSource = "praydog" | "joeyhodge";

export interface UevrReleaseInfo {
  tag: string;
  displayName: string;
  source: UevrSource;
  channel: "nightly" | "stable" | "fork";
  publishedAt: string;
  downloadUrl: string;
  sha256Url: string | null;
  sizeBytes: number;
  installed: boolean;
  dllsHealthy: boolean;
  installDir: string | null;
}

export interface ModReleaseInfo {
  tag: string;
  name: string;
  body: string;
  publishedAt: string;
  downloadUrl: string;
  assetName: string;
  sizeBytes: number;
  prerelease: boolean;
}

export interface DownloadProgress {
  id: string;
  label: string;
  downloaded: number;
  total: number | null;
  stage: "downloading" | "verifying" | "extracting" | "done" | "error";
}

export interface LaunchEvent {
  stage: string;
  message: string;
  pid: number | null;
}

export interface UevrConnectionState {
  connected: boolean;
  pid: number;
  gamePath: string;
  commandThreadId: number;
}

export interface LauncherInfo {
  version: string;
  installMode: "installed" | "portable" | "dev";
  exePath: string;
  repo: string;
}

export interface LauncherReleaseInfo {
  tag: string;
  version: string;
  name: string;
  body: string;
  publishedAt: string;
  prerelease: boolean;
  setupUrl: string | null;
  setupAssetName: string | null;
  setupSizeBytes: number;
  portableUrl: string | null;
  portableAssetName: string | null;
  portableSizeBytes: number;
  sha256sumsUrl: string | null;
}
