import { useEffect, useMemo, useState, type FormEvent } from "react";
import {
  useMutation,
  useQuery,
  useQueryClient,
  type UseMutationResult,
} from "@tanstack/react-query";
import {
  Alert,
  Accordion,
  AccordionDetails,
  AccordionSummary,
  Box,
  Button,
  Card,
  CardContent,
  Chip,
  CircularProgress,
  CssBaseline,
  Divider,
  Dialog,
  DialogActions,
  DialogContent,
  DialogContentText,
  DialogTitle,
  FormControlLabel,
  MenuItem,
  Paper,
  Stack,
  Switch,
  TextField,
  ThemeProvider,
  Typography,
  createTheme,
} from "@mui/material";

import { GpoWorkspace } from "./GpoWorkspace";
import { RoutingWorkspace } from "./RoutingWorkspace";
import { usePreviewController } from "./PreviewController";
import type { StereoLevels } from "./pcmPreview";
import { createPipelineId } from "./routeStaging";
import {
  ApiRequestError,
  bootstrapAdmin,
  changeAdminPassword,
  cancelAssignment as cancelAssignmentRequest,
  cancelCapacityRequest,
  fetchAdminAuthStatus,
  fetchAdminSession,
  createDestination as createDestinationRequest,
  createSource as createSourceRequest,
  deleteSource,
  deleteDestination,
  discoverZephyr,
  fetchDestinations,
  fetchNetworkInterfaces,
  fetchGpioMonitor,
  fetchReadiness,
  fetchPipelineAssignment,
  fetchCapacityRequest,
  fetchRoutes,
  fetchSources,
  setAutomationNumber,
  loginAdmin,
  logoutAdmin,
  planRoute,
  planRouteAssignment,
  startAssignment as startAssignmentRequest,
  stopAssignment as stopAssignmentRequest,
  updateDestination as updateDestinationRequest,
  updateSource as updateSourceRequest,
  recoverAdmin,
  setCsrfToken,
  validateDestination,
  validateSource,
  type DestinationMediaProfile,
  type DestinationRecord,
  type GpioMonitorSnapshot,
  type PlanRouteAssignmentInput,
  type RouteRecord,
  type RoutePlan,
  type SourceMediaProfile,
  type SourceRecord,
  type ZephyrDiscoveredIdentity,
} from "./api";

const apiBaseUrl = import.meta.env.VITE_ARC_API_BASE_URL ?? "";
const capacityAttemptStorageKey = "arc-capacity-attempt";

export function GpioMonitorPanel({ snapshot }: { snapshot: GpioMonitorSnapshot | null }) {
  if (!snapshot) {
    return <Typography>No active Zephyr UDP receiver for this source.</Typography>;
  }
  const packetFields = snapshot.lastPacketFields;
  return (
    <Stack spacing={1}>
      <Typography>GPIO status: {snapshot.state}</Typography>
      <Typography variant="body2">
        Input diagnostics do not control physical outputs.
      </Typography>
      <Stack direction="row" spacing={1} flexWrap="wrap">
        {[0, 1, 2, 3, 4].map((pin) => (
          <Chip key={pin} label={`Pin ${pin + 1}: ${
            snapshot.logicalMask === null ? "unknown" : (snapshot.logicalMask & (1 << pin)) !== 0 ? "on" : "off"
          }`} />
        ))}
      </Stack>
      {snapshot.lastReceivedAt && <Typography variant="body2">Last GPIO packet: {new Date(snapshot.lastReceivedAt).toLocaleString()}</Typography>}
      {packetFields && (
        <Typography variant="body2">
          Latest observed packet fields: {packetFields.providerFields.map((value, index) => {
            const expected = packetFields.expectedProviderFields[index];
            const group = packetFields.groupFieldOffset === index + 1 ? " (group)" : "";
            return `${index + 1}: ${value}${group} (${expected == null ? "unchecked" : value === expected ? "match" : `expected ${expected}`})`;
          }).join(", ")}. Byte 0: {packetFields.field0}; opaque bytes 8–9: {packetFields.opaque89};
          length {packetFields.lengthValid ? "valid" : "invalid"}.
        </Typography>
      )}
      {snapshot.historyDropped > 0 && <Typography variant="body2">Older diagnostic events discarded: {snapshot.historyDropped}</Typography>}
      {snapshot.recentEvents.slice(-5).reverse().map((event) => (
        <Typography variant="body2" key={event.eventId}>
          {new Date(event.receivedAt).toLocaleString()}: {event.eventType === "zephyr_gpio_transition"
            ? `Pin ${event.attributes.pin === undefined ? "unknown" : event.attributes.pin + 1} ${event.logicalState === null ? "unknown" : event.logicalState ? "on" : "off"}`
            : event.eventType === "zephyr_gpio_rejected"
              ? `packet rejected (${event.attributes.reason ?? "invalid payload"})`
              : `state unknown (${event.attributes.reason ?? "discontinuity"})`}
          {event.attributes.observedPulseDurationMs != null && ` (observed input pulse: ${event.attributes.observedPulseDurationMs} ms)`}
        </Typography>
      ))}
      {snapshot.softwareOutputs && (
        <>
          <Typography variant="subtitle1">Software-only logical outputs</Typography>
          <Typography variant="body2">
            Software-only diagnostic actions. Audio alignment is not verified. No physical equipment is controlled.
          </Typography>
          <Stack direction="row" spacing={1} flexWrap="wrap">
            {snapshot.softwareOutputs.states.map((state, pin) => (
              <Chip key={pin} label={`Software output ${pin + 1}: ${
                state === null ? "unknown" : state ? "on" : "off"
              }`} />
            ))}
          </Stack>
          {snapshot.softwareOutputs.historyDropped > 0 && (
            <Typography variant="body2">Older software actions discarded: {snapshot.softwareOutputs.historyDropped}</Typography>
          )}
          {snapshot.softwareOutputs.recentActions.slice(-5).reverse().map((action) => (
            <Typography variant="body2" key={action.sourceEventId}>
              {new Date(action.appliedAt).toLocaleString()}: input {action.inputPin + 1} → software output {action.outputPin + 1} {action.logicalState ? "on" : "off"}
              {action.observedPulseDurationMs != null && ` (observed input pulse: ${action.observedPulseDurationMs} ms)`}
            </Typography>
          ))}
        </>
      )}
    </Stack>
  );
}

export function zephyrIdentityConfirmed(
  port: string,
  audioSsrc: string,
  gpioSsrc: string,
  unconfirmed?: ZephyrDiscoveredIdentity,
): boolean {
  return !!port && !!audioSsrc && !!gpioSsrc && !unconfirmed &&
    Number.isInteger(Number(port)) && Number(port) >= 1 && Number(port) <= 65535 &&
    [audioSsrc, gpioSsrc].every((value) =>
      Number.isInteger(Number(value)) && Number(value) >= 0 && Number(value) <= 4294967295,
    );
}

export function validSoftwareGpioDebounce(value: string): boolean {
  return /^\d+$/.test(value) && Number.isSafeInteger(Number(value));
}

export function validZephyrAudioBuffer(value: string): boolean {
  return /^\d+$/.test(value) && Number(value) <= 5000;
}

export function validGpioProviderFields(fields: string[], groupOffset: string): boolean {
  if (fields.length !== 7 || !fields.every((field) =>
    field === "" || (/^\d+$/.test(field) && Number(field) <= 255))) return false;
  if (groupOffset === "") return true;
  return /^[1-7]$/.test(groupOffset) && fields[Number(groupOffset) - 1] !== "";
}

function storedCapacityAttempt(): PlanRouteAssignmentInput | undefined {
  try {
    const raw = sessionStorage.getItem(capacityAttemptStorageKey);
    if (!raw) return undefined;
    const value = JSON.parse(raw) as PlanRouteAssignmentInput;
    if (value.allowWaiting === true && typeof value.pipelineId === "string" &&
        typeof value.idempotencyKey === "string" && typeof value.sourceId === "string" &&
        typeof value.sourceRevision === "number" && typeof value.destinationId === "string" &&
        typeof value.destinationRevision === "number" &&
        (value.capacityRequestId === undefined || typeof value.capacityRequestId === "string")) {
      return value;
    }
  } catch {
    // Storage can be unavailable or contain an obsolete value.
  }
  return undefined;
}

type Section = "workspace" | "inputs" | "outputs" | "gpio" | "salvos" | "admin";

const navigation: { id: Section; label: string; badge?: string }[] = [
  { id: "workspace", label: "Crosspoint Grid" },
  { id: "inputs", label: "Inputs" },
  { id: "outputs", label: "Outputs" },
  { id: "gpio", label: "GPIO Configuration" },
  { id: "salvos", label: "Salvo" },
  { id: "admin", label: "Admin Settings" },
];

const sectionTitles: Record<Section, string> = {
  workspace: "Crosspoint Grid",
  inputs: "Input Configuration",
  outputs: "Output Configuration",
  gpio: "GPIO Configuration",
  salvos: "Salvo",
  admin: "Admin Settings",
};

const sectionDescriptions: Partial<Record<Section, string>> = {
  workspace: "Route connections and signal flow.",
  inputs: "Configure audio sources. Configuration checks run automatically on save.",
  outputs: "Configure audio destinations. Configuration checks run automatically on save.",
  gpio: "Configure GPO outputs and monitor signal events.",
  salvos: "Save and take groups of crosspoint routes.",
  admin: "Manage system settings, security and worker diagnostics.",
};

export function SectionHeading({ section }: { section: Section }) {
  const description = sectionDescriptions[section];
  return (
    <Box>
      <Typography variant="h5" component="h1" sx={{ fontWeight: 650 }}>
        {sectionTitles[section]}
      </Typography>
      {description && (
        <Typography variant="body2" color="text.secondary" sx={{ mt: 0.5 }}>
          {description}
        </Typography>
      )}
    </Box>
  );
}

export function SidebarBrand({ themeMode }: { themeMode: "dark" | "light" }) {
  return (
    <Stack
      direction="row"
      spacing={1.25}
      alignItems="center"
      sx={{ minHeight: 88, px: 2, borderBottom: 1, borderColor: "divider" }}
    >
      <Box
        component="img"
        src={themeMode === "dark" ? "/ARC-Light-128.png" : "/ARC-Dark-128.png"}
        alt=""
        aria-hidden="true"
        sx={{ width: 64, height: 64, objectFit: "contain", flexShrink: 0 }}
      />
      <Typography
        variant="caption"
        color="text.secondary"
        sx={{ flex: 1, textAlign: "center", fontWeight: 700 }}
      >
        Audio Routing Controller
      </Typography>
    </Stack>
  );
}

export function App() {
  const queryClient = useQueryClient();
  const [recoveryToken, setRecoveryToken] = useState<string>();
  const [logoutError, setLogoutError] = useState("");
  const authStatus = useQuery({
    queryKey: ["auth", "status"],
    queryFn: () => fetchAdminAuthStatus(apiBaseUrl),
    retry: false,
  });
  const session = useQuery({
    queryKey: ["auth", "session"],
    queryFn: () => fetchAdminSession(apiBaseUrl),
    enabled: authStatus.isSuccess && !authStatus.data.bootstrap_required,
    retry: false,
  });

  useEffect(() => {
    const refreshSession = () => {
      setCsrfToken(undefined);
      void queryClient.invalidateQueries({ queryKey: ["auth", "session"] });
    };
    window.addEventListener("arc-auth-required", refreshSession);
    return () => window.removeEventListener("arc-auth-required", refreshSession);
  }, [queryClient]);

  useEffect(() => {
    setCsrfToken(session.data?.csrf_token);
  }, [session.data?.csrf_token]);

  if (authStatus.isPending) {
    return <AuthLoading />;
  }
  if (authStatus.isError) {
    return (
      <AuthMessage
        message="Administrator authentication could not be reached."
        onRetry={() => void authStatus.refetch()}
      />
    );
  }
  if (authStatus.data.bootstrap_required) {
    return (
      <AdminAuthScreen
        mode="bootstrap"
        onAuthenticated={(csrf) => {
          setCsrfToken(csrf);
          void queryClient.invalidateQueries({ queryKey: ["auth", "status"] });
          void queryClient.invalidateQueries({ queryKey: ["auth", "session"] });
        }}
        onRecovered={() => undefined}
      />
    );
  }
  if (session.isPending) {
    return <AuthLoading />;
  }
  if (session.isError) {
    if (
      session.error instanceof ApiRequestError &&
      session.error.status !== 401
    ) {
      return (
        <AuthMessage
          message="The administrator session could not be verified."
          onRetry={() => void session.refetch()}
        />
      );
    }
    return (
      <AdminAuthScreen
        mode="login"
        onAuthenticated={(csrf) => {
          setCsrfToken(csrf);
          void queryClient.invalidateQueries({ queryKey: ["auth", "session"] });
        }}
        onRecovered={(token, csrf) => {
          setRecoveryToken(token);
          setCsrfToken(csrf);
          void queryClient.invalidateQueries({ queryKey: ["auth", "status"] });
          void queryClient.invalidateQueries({ queryKey: ["auth", "session"] });
        }}
      />
    );
  }

  async function handleLogout() {
    setLogoutError("");
    try {
      await logoutAdmin(apiBaseUrl);
      setCsrfToken(undefined);
      await queryClient.invalidateQueries({ queryKey: ["auth", "session"] });
    } catch (error) {
      setLogoutError(
        error instanceof Error ? error.message : "Unable to sign out.",
      );
    }
  }

  return (
    <WorkspaceApp
      username={session.data.username}
      logoutError={logoutError}
      recoveryToken={recoveryToken}
      onLogout={handleLogout}
      onDismissRecovery={() => setRecoveryToken(undefined)}
      onPasswordChanged={() => {
        setCsrfToken(undefined);
        void queryClient.invalidateQueries({ queryKey: ["auth", "session"] });
      }}
    />
  );
}

function AuthLoading() {
  return (
    <Box
      sx={{
        minHeight: "100vh",
        display: "grid",
        placeItems: "center",
        bgcolor: "#0d151c",
        color: "white",
      }}
    >
      <CircularProgress aria-label="Loading administrator authentication" />
    </Box>
  );
}

function AuthMessage({
  message,
  onRetry,
}: {
  message: string;
  onRetry: () => void;
}) {
  return (
    <Box sx={{ maxWidth: 520, mx: "auto", mt: 10, p: 3 }}>
      <Stack spacing={2}>
        <Alert severity="error">{message}</Alert>
        <Button onClick={onRetry} variant="contained">
          Retry
        </Button>
      </Stack>
    </Box>
  );
}

function AdminAuthScreen({
  mode: initialMode,
  onAuthenticated,
  onRecovered,
}: {
  mode: "bootstrap" | "login";
  onAuthenticated: (csrfToken: string) => void;
  onRecovered: (recoveryToken: string, csrfToken: string) => void;
}) {
  const [mode, setMode] = useState<"bootstrap" | "login" | "recover">(
    initialMode,
  );
  const [username, setUsername] = useState("");
  const [password, setPassword] = useState("");
  const [confirmPassword, setConfirmPassword] = useState("");
  const [secretToken, setSecretToken] = useState("");
  const [error, setError] = useState("");
  const [pending, setPending] = useState(false);

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    setError("");
    if (mode !== "login" && password !== confirmPassword) {
      setError("The password entries do not match.");
      return;
    }
    setPending(true);
    try {
      if (mode === "bootstrap") {
        const result = await bootstrapAdmin(
          secretToken,
          username,
          password,
          apiBaseUrl,
        );
        onAuthenticated(result.csrf_token);
      } else if (mode === "login") {
        const result = await loginAdmin(username, password, apiBaseUrl);
        onAuthenticated(result.csrf_token);
      } else {
        const result = await recoverAdmin(
          secretToken,
          password,
          apiBaseUrl,
        );
        onRecovered(result.replacement_recovery_token, result.csrf_token);
      }
    } catch (requestError) {
      setError(
        requestError instanceof ApiRequestError && requestError.status === 401
          ? "The supplied credentials were rejected."
          : "The request failed. Check the values and try again.",
      );
    } finally {
      setPending(false);
    }
  }

  const bootstrap = mode === "bootstrap";
  const recovering = mode === "recover";

  return (
    <Box
      sx={{
        minHeight: "100vh",
        display: "grid",
        placeItems: "center",
        px: 2,
        bgcolor: "#0d151c",
      }}
    >
      <Card sx={{ width: "100%", maxWidth: 440 }}>
        <CardContent sx={{ p: 3 }}>
          <Stack component="form" spacing={2} onSubmit={submit}>
            <Typography variant="h5" component="h1">
              {bootstrap
                ? "Set up ARC administrator"
                : recovering
                  ? "Recover administrator access"
                  : "Sign in to ARC"}
            </Typography>
            <Typography variant="body2" color="text.secondary">
              {bootstrap
                ? "Use the one-time bootstrap secret from your deployment to create the administrator account."
                : recovering
                  ? "Use the recovery secret to reset the administrator password. A replacement recovery secret will be shown once."
                  : "Sign in with the local administrator account."}
            </Typography>
            {error && <Alert severity="error">{error}</Alert>}
            {(bootstrap || recovering) && (
              <TextField
                label={bootstrap ? "Bootstrap secret" : "Recovery secret"}
                value={secretToken}
                onChange={(event) => setSecretToken(event.target.value)}
                autoComplete="off"
                required
              />
            )}
            {(bootstrap || mode === "login") && (
              <TextField
                label="Username"
                value={username}
                onChange={(event) => setUsername(event.target.value)}
                autoComplete="username"
                required
              />
            )}
            <TextField
              label={mode === "login" ? "Password" : "New password"}
              type="password"
              value={password}
              onChange={(event) => setPassword(event.target.value)}
              autoComplete={mode === "login" ? "current-password" : "new-password"}
              inputProps={{ minLength: mode === "login" ? undefined : 12, maxLength: 128 }}
              required
            />
            {mode !== "login" && (
              <TextField
                label="Confirm new password"
                type="password"
                value={confirmPassword}
                onChange={(event) => setConfirmPassword(event.target.value)}
                autoComplete="new-password"
                inputProps={{ minLength: 12, maxLength: 128 }}
                required
              />
            )}
            <Button type="submit" variant="contained" disabled={pending}>
              {pending
                ? "Please wait..."
                : bootstrap
                  ? "Create administrator"
                  : recovering
                    ? "Reset password"
                    : "Sign in"}
            </Button>
            {!bootstrap && (
              <Button
                onClick={() => {
                  setError("");
                  setMode(recovering ? "login" : "recover");
                  setPassword("");
                  setConfirmPassword("");
                  setSecretToken("");
                }}
              >
                {recovering ? "Return to sign in" : "Recover access"}
              </Button>
            )}
          </Stack>
        </CardContent>
      </Card>
    </Box>
  );
}

function WorkspaceApp({
  username,
  logoutError,
  recoveryToken,
  onLogout,
  onDismissRecovery,
  onPasswordChanged,
}: {
  username: string;
  logoutError: string;
  recoveryToken?: string;
  onLogout: () => Promise<void>;
  onDismissRecovery: () => void;
  onPasswordChanged: () => void;
}) {
  const queryClient = useQueryClient();
  const preview = usePreviewController(apiBaseUrl);
  const interfaces = useQuery({
    queryKey: ["network-interfaces"],
    queryFn: () => fetchNetworkInterfaces(apiBaseUrl),
    refetchInterval: 30000,
  });
  const [section, setSection] = useState<Section>("workspace");
  const [themeMode, setThemeMode] = useState<"dark" | "light">("dark");
  const [sourceName, setSourceName] = useState("");
  const [editingSourceId, setEditingSourceId] = useState<string>();
  const [sourceAdts, setSourceAdts] = useState<
    Extract<SourceMediaProfile, { kind: "zephyr_connect_tcp" }>["adts"] | undefined
  >();
  const [sourceGpio, setSourceGpio] = useState<
    Extract<SourceMediaProfile, { kind: "zephyr_connect_rtp" }>["gpio"] | undefined
  >();
  const [sourceSoftwarePins, setSourceSoftwarePins] = useState<(number | null)[]>([null, null, null, null, null]);
  const [sourceDebounceMs, setSourceDebounceMs] = useState("0");
  const [sourceAudioBufferMs, setSourceAudioBufferMs] = useState("500");
  const [sourceProviderFields, setSourceProviderFields] = useState<string[]>(Array(7).fill(""));
  const [sourceGroupOffset, setSourceGroupOffset] = useState("");
  const [sourceKind, setSourceKind] =
    useState<SourceMediaProfile["kind"]>("srt_mpeg_ts");
  const [sourceDevice, setSourceDevice] = useState("hw:1,0");
  const [sourceUri, setSourceUri] = useState("");
  const [sourceHost, setSourceHost] = useState("127.0.0.1");
  const [sourceBindAddress, setSourceBindAddress] = useState("0.0.0.0");
  const [sourcePort, setSourcePort] = useState("5000");
  const [sourcePayloadType, setSourcePayloadType] = useState("96");
  const [sourceMulticastInterface, setSourceMulticastInterface] = useState("");
  const [sourceNetworkInterface, setSourceNetworkInterface] = useState("");
  const [sourceTcpControlEnabled, setSourceTcpControlEnabled] = useState(false);
  const [sourceInterfaceId, setSourceInterfaceId] = useState("");
  const [sourceAllowedAddress, setSourceAllowedAddress] = useState("");
  const [sourceAllowedPort, setSourceAllowedPort] = useState("");
  const [sourceAudioSsrc, setSourceAudioSsrc] = useState("");
  const [sourceGpioSsrc, setSourceGpioSsrc] = useState("");
  const [sourceGpioPayloadType, setSourceGpioPayloadType] = useState(25);
  const [sourceAutoRelearn, setSourceAutoRelearn] = useState(false);
  const [sourceMode, setSourceMode] = useState<"caller" | "listener">(
    "caller",
  );
  const [destinationName, setDestinationName] = useState("");
  const [editingDestinationId, setEditingDestinationId] = useState<string>();
  const [destinationKind, setDestinationKind] =
    useState<DestinationMediaProfile["kind"]>("srt_mpeg_ts");
  const [destinationDevice, setDestinationDevice] = useState("");
  const [destinationAddress, setDestinationAddress] =
    useState("127.0.0.1");
  const [destinationPort, setDestinationPort] = useState("6000");
  const [destinationPayloadType, setDestinationPayloadType] = useState("96");
  const [destinationPacketTime, setDestinationPacketTime] = useState("");
  const [destinationNetworkInterface, setDestinationNetworkInterface] = useState("");
  const [destinationLocation, setDestinationLocation] = useState("/var/lib/arc/hls/segment%05d.ts");
  const [destinationIcecastHost, setDestinationIcecastHost] = useState("127.0.0.1");
  const [destinationIcecastMount, setDestinationIcecastMount] = useState("/arc");
  const [destinationIcecastUsername, setDestinationIcecastUsername] = useState("source");
  const [destinationIcecastPassword, setDestinationIcecastPassword] = useState("");
  const [destinationIcecastCodec, setDestinationIcecastCodec] =
    useState<"aac" | "mp3" | "opus">("mp3");
  const [destinationMode, setDestinationMode] =
    useState<"caller" | "listener">("caller");
  const [sourceId, setSourceId] = useState("");
  const [destinationId, setDestinationId] = useState("");
  const [assignmentRequest, setAssignmentRequestState] =
    useState<PlanRouteAssignmentInput | undefined>(storedCapacityAttempt);
  const setAssignmentRequest = (value: PlanRouteAssignmentInput | undefined) => {
    try {
      if (value?.allowWaiting) {
        sessionStorage.setItem(capacityAttemptStorageKey, JSON.stringify(value));
      } else {
        sessionStorage.removeItem(capacityAttemptStorageKey);
      }
    } catch {
      // The request remains usable in this tab when storage is unavailable.
    }
    setAssignmentRequestState(value);
  };

  const theme = useMemo(
    () =>
      createTheme({
        palette: {
          mode: themeMode,
          primary: { main: themeMode === "dark" ? "#4ea8ff" : "#1769aa" },
          background:
            themeMode === "dark"
              ? { default: "#0d151c", paper: "#131f28" }
              : { default: "#f3f6f9", paper: "#ffffff" },
          divider: themeMode === "dark" ? "#24323d" : "#dce3e9",
        },
        shape: { borderRadius: 8 },
        typography: {
          fontFamily:
            '"Segoe UI", "Inter", "Roboto", "Helvetica Neue", sans-serif',
        },
        components: {
          MuiCard: {
            styleOverrides: {
              root: ({ theme }) => ({
                backgroundImage: "none",
                border: `1px solid ${theme.palette.divider}`,
              }),
            },
          },
          MuiButton: {
            styleOverrides: { root: { textTransform: "none" } },
          },
        },
      }),
    [themeMode],
  );

  const health = useQuery({
    queryKey: ["api", "readiness"],
    queryFn: () => fetchReadiness(apiBaseUrl),
    retry: 1,
  });
  const sources = useQuery({
    queryKey: ["sources"],
    queryFn: () => fetchSources(apiBaseUrl),
  });
  const gpioSource = sources.data?.find(
    (source) => source.id === editingSourceId && source.configuration.kind === "zephyr_connect_rtp",
  );
  const gpioMonitor = useQuery({
    queryKey: ["gpio-monitor", gpioSource?.id, gpioSource?.currentRevision],
    queryFn: () => {
      if (!gpioSource) throw new Error("No Zephyr UDP source selected");
      return fetchGpioMonitor(gpioSource.id, apiBaseUrl);
    },
    enabled: section === "inputs" && Boolean(gpioSource),
    refetchInterval: 2000,
    retry: false,
  });
  const destinations = useQuery({
    queryKey: ["destinations"],
    queryFn: () => fetchDestinations(apiBaseUrl),
  });
  const routes = useQuery({
    queryKey: ["routes"],
    queryFn: () => fetchRoutes(apiBaseUrl),
  });
  const createSource = useMutation({
    mutationFn: (input: {
      friendlyName: string;
      profile: SourceMediaProfile;
    }) => createSourceRequest(input.friendlyName, input.profile, apiBaseUrl),
    onSuccess: async () => {
      resetSourceForm();
      await queryClient.invalidateQueries({ queryKey: ["sources"] });
    },
  });
  const createDestination = useMutation({
    mutationFn: (input: {
      friendlyName: string;
      profile: DestinationMediaProfile;
    }) =>
      createDestinationRequest(input.friendlyName, input.profile, apiBaseUrl),
    onSuccess: async () => {
      setDestinationName("");
      await queryClient.invalidateQueries({ queryKey: ["destinations"] });
    },
  });
  const updateSource = useMutation({
    mutationFn: (input: {
      id: string;
      friendlyName: string;
      profile: SourceMediaProfile;
    }) =>
      updateSourceRequest(
        input.id,
        input.friendlyName,
        input.profile,
        apiBaseUrl,
      ),
    onSuccess: async () => {
      resetSourceForm();
      await queryClient.invalidateQueries({ queryKey: ["sources"] });
    },
  });
  const updateDestination = useMutation({
    mutationFn: (input: {
      id: string;
      friendlyName: string;
      profile: DestinationMediaProfile;
    }) =>
      updateDestinationRequest(
        input.id,
        input.friendlyName,
        input.profile,
        apiBaseUrl,
      ),
    onSuccess: async () => {
      resetDestinationForm();
      await queryClient.invalidateQueries({ queryKey: ["destinations"] });
    },
  });
  const sourceValidation = useMutation({
    mutationFn: (id: string) => validateSource(id, apiBaseUrl),
    onSuccess: async () =>
      queryClient.invalidateQueries({ queryKey: ["sources"] }),
  });
  const zephyrDiscovery = useMutation({
    mutationFn: (input: { bindAddress: string; port: number; senderAddress: string; gpioPayloadType: number }) =>
      discoverZephyr(input.bindAddress, input.port, input.senderAddress, input.gpioPayloadType, apiBaseUrl),
  });
  const destinationValidation = useMutation({
    mutationFn: (id: string) => validateDestination(id, apiBaseUrl),
    onSuccess: async () =>
      queryClient.invalidateQueries({ queryKey: ["destinations"] }),
  });
  const routePlan = useMutation({
    mutationFn: ({
      source,
      destination,
    }: {
      source: SourceMediaProfile;
      destination: DestinationMediaProfile;
    }) => planRoute(source, destination, apiBaseUrl),
  });

  const selectedSource =
    sources.data?.find((source) => source.id === sourceId) ??
    sources.data?.[0];
  const selectedDestination =
    destinations.data?.find(
      (destination) => destination.id === destinationId,
    ) ?? destinations.data?.[0];

  function beginEdit(record: SourceRecord | DestinationRecord) {
    zephyrDiscovery.reset();
    createSource.reset();
    createDestination.reset();
    updateSource.reset();
    updateDestination.reset();

    if ("sourceType" in record) {
      setEditingSourceId(record.id);
      setSourceNetworkInterface("networkInterface" in record.configuration ? record.configuration.networkInterface ?? "" : "");
      setSourceMulticastInterface("");
      setSourceTcpControlEnabled(false);
      setSourceAdts(undefined);
      setSourceGpio(undefined);
      setSourceSoftwarePins([null, null, null, null, null]);
      setSourceDebounceMs("0");
      setSourceAudioBufferMs("500");
      setSourceProviderFields(Array(7).fill(""));
      setSourceGroupOffset("");
      setSourceName(record.friendlyName);
      setSourceKind(record.configuration.kind);
      if (record.configuration.kind === "alsa_l16") {
        setSourceDevice(record.configuration.device);
      } else if (record.configuration.kind === "wasapi_l16") {
        setSourceDevice(record.configuration.device);
      } else if (record.configuration.kind === "udp_mpeg_ts") {
        setSourceBindAddress(record.configuration.bindAddress);
        setSourcePort(String(record.configuration.port));
      } else if (record.configuration.kind === "hls" || record.configuration.kind === "icecast") {
        setSourceUri(record.configuration.uri);
      } else if (record.configuration.kind === "srt_mpeg_ts") {
        setSourceHost(record.configuration.host);
        setSourcePort(String(record.configuration.port));
        setSourceMode(record.configuration.mode);
      } else {
        setSourceBindAddress(record.configuration.bindAddress);
        setSourcePort(String(record.configuration.port));
        if (
          record.configuration.kind === "rtp_l16" ||
          record.configuration.kind === "rtp_l24"
        ) {
          setSourcePayloadType(String(record.configuration.payloadType));
          if (record.configuration.kind === "rtp_l24") {
            setSourceMulticastInterface(record.configuration.multicastInterface ?? "");
          }
        } else if (record.configuration.kind === "zephyr_connect_tcp") {
          setSourceInterfaceId(record.configuration.interfaceId);
          setSourceAllowedAddress(record.configuration.allowedSourceAddress);
          setSourceAdts(record.configuration.adts);
          setSourceTcpControlEnabled(!!record.configuration.interleavedGpio);
          setSourceGpioPayloadType(record.configuration.interleavedGpio?.payloadType ?? 99);
          setSourceGpioSsrc(record.configuration.interleavedGpio ? String(record.configuration.interleavedGpio.ssrc) : "");
        } else if (record.configuration.kind === "zephyr_connect_rtp") {
          setSourceInterfaceId(record.configuration.interfaceId);
          setSourceBindAddress(record.configuration.bindAddress);
          setSourcePort(String(record.configuration.port));
          setSourceAllowedAddress(record.configuration.allowedSourceAddress);
          setSourceAllowedPort(String(record.configuration.allowedSourcePort));
          setSourceAudioSsrc(String(record.configuration.audioSsrc));
          setSourceGpioSsrc(String(record.configuration.gpioSsrc));
          setSourceGpioPayloadType(record.configuration.gpioPayloadType);
          setSourceAutoRelearn(record.configuration.autoRelearnIdentity ?? false);
          setSourceAdts(record.configuration.adts);
          setSourceGpio(record.configuration.gpio);
          setSourceSoftwarePins(record.configuration.gpio.softwareOutputPins ?? [null, null, null, null, null]);
          setSourceDebounceMs(String(record.configuration.gpio.transitionDebounceMs));
          setSourceAudioBufferMs(String(record.configuration.audioBufferMs ?? 500));
          setSourceProviderFields((record.configuration.gpio.expectedProviderFields ?? Array(7).fill(null))
            .map((value) => value === null ? "" : String(value)));
          setSourceGroupOffset(record.configuration.gpio.groupFieldOffset == null ? "" : String(record.configuration.gpio.groupFieldOffset));
        }
      }
      return;
    }

    setEditingDestinationId(record.id);
    setDestinationNetworkInterface("networkInterface" in record.configuration ? record.configuration.networkInterface ?? "" : "");
    setDestinationName(record.friendlyName);
    setDestinationKind(record.configuration.kind);
    setDestinationPacketTime("");
    if (record.configuration.kind === "srt_mpeg_ts") {
      setDestinationAddress(record.configuration.host);
      setDestinationPort(String(record.configuration.port));
      setDestinationMode(record.configuration.mode);
    } else if (record.configuration.kind === "udp_mpeg_ts") {
      setDestinationAddress(record.configuration.address);
      setDestinationPort(String(record.configuration.port));
    } else if (record.configuration.kind === "hls") {
      setDestinationLocation(record.configuration.location);
    } else if (record.configuration.kind === "icecast") {
      setDestinationIcecastHost(record.configuration.host);
      setDestinationPort(String(record.configuration.port));
      setDestinationIcecastMount(record.configuration.mount);
      setDestinationIcecastUsername(record.configuration.username);
      setDestinationIcecastPassword(record.configuration.password);
      setDestinationIcecastCodec(record.configuration.codec);
    } else if (record.configuration.kind === "alsa_l16" || record.configuration.kind === "wasapi_l16") {
      setDestinationDevice(record.configuration.device);
    } else {
      setDestinationAddress(record.configuration.address);
      setDestinationPort(String(record.configuration.port));
      setDestinationPayloadType(String(record.configuration.payloadType));
      setDestinationPacketTime(record.configuration.packetTimeUs === undefined ? "" : String(record.configuration.packetTimeUs));
    }
  }

  function cancelSourceEdit() {
    resetSourceForm();
    createSource.reset();
    updateSource.reset();
  }

  function resetSourceForm() {
    zephyrDiscovery.reset();
    setEditingSourceId(undefined);
    setSourceAdts(undefined);
    setSourceGpio(undefined);
    setSourceSoftwarePins([null, null, null, null, null]);
    setSourceDebounceMs("0");
    setSourceAudioBufferMs("500");
    setSourceProviderFields(Array(7).fill(""));
    setSourceGroupOffset("");
    setSourceName("");
    setSourceKind("srt_mpeg_ts");
    setSourceDevice("hw:1,0");
    setSourceHost("127.0.0.1");
    setSourceBindAddress("0.0.0.0");
    setSourcePort("5000");
    setSourcePayloadType("96");
    setSourceMulticastInterface("");
    setSourceNetworkInterface("");
    setSourceTcpControlEnabled(false);
    setSourceInterfaceId("");
    setSourceAllowedAddress("");
    setSourceAllowedPort("");
    setSourceAudioSsrc("");
    setSourceGpioSsrc("");
    setSourceGpioPayloadType(25);
    setSourceAutoRelearn(false);
    setSourceMode("caller");
  }

  function cancelDestinationEdit() {
    resetDestinationForm();
    createDestination.reset();
    updateDestination.reset();
  }

  function resetDestinationForm() {
    setEditingDestinationId(undefined);
    setDestinationName("");
    setDestinationKind("srt_mpeg_ts");
    setDestinationDevice("");
    setDestinationAddress("127.0.0.1");
    setDestinationPort("6000");
    setDestinationPayloadType("96");
    setDestinationPacketTime("");
    setDestinationNetworkInterface("");
    setDestinationMode("caller");
  }

  function submitSource(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (sourceKind === "zephyr_connect_rtp" && !zephyrIdentityConfirmed(
      sourceAllowedPort, sourceAudioSsrc, sourceGpioSsrc, zephyrDiscovery.data,
    )) {
      return;
    }
    if (sourceKind === "zephyr_connect_rtp" &&
        sourceSoftwarePins.some((pin) => pin !== null) &&
        !validSoftwareGpioDebounce(sourceDebounceMs)) {
      return;
    }
    if (sourceKind === "zephyr_connect_rtp" &&
        !validGpioProviderFields(sourceProviderFields, sourceGroupOffset)) {
      return;
    }
    if (sourceKind === "zephyr_connect_rtp" && !validZephyrAudioBuffer(sourceAudioBufferMs)) {
      return;
    }
    const profile: SourceMediaProfile = (() => {
      if (sourceKind === "alsa_l16") {
        return { kind: "alsa_l16", device: sourceDevice };
      }
      if (sourceKind === "wasapi_l16") {
        return { kind: "wasapi_l16", device: sourceDevice };
      }
      if (sourceKind === "udp_mpeg_ts") {
        return { kind: "udp_mpeg_ts", bindAddress: sourceBindAddress, port: Number(sourcePort), networkInterface: sourceNetworkInterface || undefined };
      }
      if (sourceKind === "hls") {
        return { kind: "hls", uri: sourceUri };
      }
      if (sourceKind === "icecast") {
        return { kind: "icecast", uri: sourceUri };
      }
      if (sourceKind === "srt_mpeg_ts") {
        return {
          kind: "srt_mpeg_ts",
          host: sourceHost,
          port: Number(sourcePort),
          mode: sourceMode,
          networkInterface: sourceNetworkInterface || undefined,
        };
      }
      if (sourceKind === "rtp_l16") {
        return {
          kind: "rtp_l16",
          bindAddress: sourceBindAddress,
          port: Number(sourcePort),
          payloadType: Number(sourcePayloadType),
          networkInterface: sourceNetworkInterface || undefined,
        };
      }
      if (sourceKind === "rtp_l24") {
        return {
          kind: "rtp_l24",
          bindAddress: sourceBindAddress,
          port: Number(sourcePort),
          payloadType: Number(sourcePayloadType),
          multicastInterface: sourceMulticastInterface.trim() || undefined,
          networkInterface: sourceNetworkInterface || undefined,
        };
      }
      if (sourceKind === "zephyr_connect_tcp") {
        return {
          kind: "zephyr_connect_tcp",
          interfaceId: sourceInterfaceId,
          bindAddress: sourceBindAddress,
          port: Number(sourcePort),
          allowedSourceAddress: sourceAllowedAddress,
          interleavedGpio: sourceTcpControlEnabled
            ? { payloadType: sourceGpioPayloadType, ssrc: Number(sourceGpioSsrc) }
            : undefined,
          adts: sourceAdts ?? {
            expectedSampleRateHz: 48000,
            expectedChannels: 2,
            maxReassemblyBytes: 65536,
          },
        };
      }
      if (sourceKind === "zephyr_connect_rtp") {
        return {
          kind: "zephyr_connect_rtp",
          interfaceId: sourceInterfaceId,
          bindAddress: sourceBindAddress,
          port: Number(sourcePort),
          allowedSourceAddress: sourceAllowedAddress,
          allowedSourcePort: Number(sourceAllowedPort),
          audioPayloadType: 99,
          gpioPayloadType: sourceGpioPayloadType,
          audioSsrc: Number(sourceAudioSsrc),
          gpioSsrc: Number(sourceGpioSsrc),
          autoRelearnIdentity: sourceAutoRelearn,
          audioBufferMs: Number(sourceAudioBufferMs),
          adts: sourceAdts ?? {
            expectedSampleRateHz: 48000,
            expectedChannels: 2,
            maxReassemblyBytes: 65536,
          },
          gpio: {
            payloadLength: 13,
            maskOffset: 10,
            enabledMask: 31,
            activeLow: true,
            heartbeatWarningMs: 10000,
            heartbeatStaleMs: 15000,
            transitionDebounceMs: 0,
            timingMode: "decoded_playout",
            timingOffsetMs: 0,
            ...sourceGpio,
            expectedProviderFields: sourceProviderFields.map((value) => value === "" ? null : Number(value)),
            groupFieldOffset: sourceGroupOffset === "" ? null : Number(sourceGroupOffset),
            softwareOutputPins: sourceSoftwarePins.some((pin) => pin !== null) ? sourceSoftwarePins : null,
            ...(sourceSoftwarePins.some((pin) => pin !== null)
              ? {
                  timingMode: (sourceGpio?.timingMode ?? "decoded_playout") as
                    "arrival" | "rtp_timestamp" | "decoded_playout" | "configured_offset",
                  timingOffsetMs: sourceGpio?.timingOffsetMs ?? 0,
                  transitionDebounceMs: Number(sourceDebounceMs),
                }
              : {}),
          },
        };
      }
      return {
        kind: "rtp_mp2t",
        bindAddress: sourceBindAddress,
        port: Number(sourcePort),
        networkInterface: sourceNetworkInterface || undefined,
      };
    })();
    if (editingSourceId) {
      updateSource.mutate({
        id: editingSourceId,
        friendlyName: sourceName,
        profile,
      });
    } else {
      createSource.mutate({ friendlyName: sourceName, profile });
    }
  }

  function submitDestination(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const profile: DestinationMediaProfile = (() => {
      if (destinationKind === "srt_mpeg_ts") {
        return {
          kind: "srt_mpeg_ts",
          host: destinationAddress,
          port: Number(destinationPort),
          mode: destinationMode,
          networkInterface: destinationNetworkInterface || undefined,
        };
      }
      if (destinationKind === "udp_mpeg_ts") {
        return { kind: "udp_mpeg_ts", address: destinationAddress, port: Number(destinationPort), networkInterface: destinationNetworkInterface || undefined };
      }
      if (destinationKind === "hls") {
        return { kind: "hls", location: destinationLocation };
      }
      if (destinationKind === "icecast") {
        return {
          kind: "icecast",
          host: destinationIcecastHost,
          port: Number(destinationPort),
          mount: destinationIcecastMount,
          username: destinationIcecastUsername,
          password: destinationIcecastPassword,
          codec: destinationIcecastCodec,
        };
      }
      if (destinationKind === "alsa_l16") {
        return { kind: "alsa_l16", device: destinationDevice };
      }
      if (destinationKind === "wasapi_l16") {
        return { kind: "wasapi_l16", device: destinationDevice };
      }
      return {
        kind: destinationKind,
        address: destinationAddress,
        port: Number(destinationPort),
        payloadType: Number(destinationPayloadType),
        networkInterface: destinationNetworkInterface || undefined,
        ...(destinationPacketTime === "" ? {} : { packetTimeUs: Number(destinationPacketTime) }),
      };
    })();
    if (editingDestinationId) {
      updateDestination.mutate({
        id: editingDestinationId,
        friendlyName: destinationName,
        profile,
      });
    } else {
      createDestination.mutate({ friendlyName: destinationName, profile });
    }
  }

  function submitRoutePlan(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (selectedSource && selectedDestination) {
      routePlan.mutate({
        source: selectedSource.configuration,
        destination: selectedDestination.configuration,
      });
    }
  }

  const healthLabel = health.isPending
    ? "Checking API"
    : health.isError
      ? "API unavailable"
      : "API online";

  return (
    <ThemeProvider theme={theme}>
      <CssBaseline />
      <Box
        sx={{
          display: "flex",
          minHeight: "100vh",
          bgcolor: "background.default",
          color: "text.primary",
        }}
      >
        <Box
          component="aside"
          sx={{
            width: { xs: 220, md: 250 },
            flexShrink: 0,
            display: "flex",
            flexDirection: "column",
            borderRight: 1,
            borderColor: "divider",
            bgcolor: "background.paper",
          }}
        >
          <SidebarBrand themeMode={themeMode} />

          <Stack spacing={0.5} sx={{ px: 1.25, py: 2, flex: 1 }}>
            {navigation.map((item) => (
              <NavigationItem
                key={item.id}
                label={item.label}
                badge={item.badge}
                selected={section === item.id}
                onClick={() => setSection(item.id)}
              />
            ))}
          </Stack>

          <Divider />
          <Stack spacing={0.75} sx={{ p: 2 }}>
            <Typography variant="body2" sx={{ fontWeight: 600 }}>
              {username}
            </Typography>
            <Typography variant="caption" color="text.secondary">
              Administrator
            </Typography>
            <Button size="small" onClick={() => void onLogout()}>
              Sign out
            </Button>
          </Stack>
        </Box>

        <Box sx={{ flex: 1, minWidth: 0, display: "flex", flexDirection: "column" }}>
          <Box
            component="header"
            sx={{
              minHeight: 88,
              px: { xs: 2, md: 3 },
              display: "flex",
              alignItems: "center",
              justifyContent: "space-between",
              gap: 2,
              py: 1.5,
              flexWrap: "wrap",
              borderBottom: 1,
              borderColor: "divider",
              bgcolor: "background.paper",
            }}
          >
            <SectionHeading section={section} />
            <Stack direction="row" spacing={2} alignItems="center" sx={{ ml: "auto", flexShrink: 0 }}>
              <Stack direction="row" spacing={1} alignItems="center">
                <Box
                  aria-hidden="true"
                  sx={{
                    width: 7,
                    height: 7,
                    borderRadius: "50%",
                    bgcolor: health.isError
                      ? "error.main"
                      : health.isPending
                        ? "warning.main"
                        : "success.main",
                    boxShadow: health.isError
                      ? "0 0 10px rgba(239,83,80,.45)"
                      : "0 0 10px rgba(76,175,80,.45)",
                  }}
                />
                <Typography variant="caption">{healthLabel}</Typography>
              </Stack>
              <FormControlLabel
                sx={{ m: 0 }}
                control={
                  <Switch
                    size="small"
                    checked={themeMode === "dark"}
                    onChange={(event) =>
                      setThemeMode(event.target.checked ? "dark" : "light")
                    }
                    inputProps={{ "aria-label": "Use dark theme" }}
                  />
                }
                label={
                  <Typography variant="caption">
                    {themeMode === "dark" ? "Dark" : "Light"}
                  </Typography>
                }
              />
            </Stack>
          </Box>

          <Box
            component="main"
            sx={{
              flex: 1,
              width: "100%",
              maxWidth: 1600,
              mx: "auto",
              p: { xs: 2, md: 3.5 },
            }}
          >
            <Stack spacing={3}>
              {logoutError && <Alert severity="error">{logoutError}</Alert>}
              {recoveryToken && (
                <Alert
                  severity="warning"
                  action={
                    <Button color="inherit" size="small" onClick={onDismissRecovery}>
                      I saved it
                    </Button>
                  }
                >
                  Save this replacement administrator recovery token securely.
                  It will not be shown again: <strong>{recoveryToken}</strong>
                </Alert>
              )}
              <Box hidden={section !== "workspace" && section !== "admin"}>
                <WorkspaceView
                  showDiagnostics={section === "admin"}
                  sources={sources.data ?? []}
                  destinations={destinations.data ?? []}
                  routes={routes.data ?? []}
                  routesLoading={routes.isLoading}
                  routesError={routes.isError ? routes.error.message : ""}
                  selectedSourceId={selectedSource?.id ?? ""}
                  selectedDestinationId={selectedDestination?.id ?? ""}
                  assignmentRequest={assignmentRequest}
                  onAssignmentRequestChange={setAssignmentRequest}
                  onSourceChange={setSourceId}
                  onDestinationChange={setDestinationId}
                  onPlan={submitRoutePlan}
                  routePlan={routePlan}
                  sourceError={sources.isError ? sources.error.message : ""}
                  destinationError={
                    destinations.isError ? destinations.error.message : ""
                  }
                  preview={{ name: preview.state.name, levels: preview.state.levels, busy: preview.state.phase !== "idle" }}
                  onPreview={(id) => {
                    const source = sources.data?.find((item) => item.id === id);
                    if (source) preview.start(source.id, source.friendlyName);
                  }}
                />
              </Box>

              <Box hidden={section !== "salvos"}>
                <RoutingWorkspace
                  apiBaseUrl={apiBaseUrl}
                  mode="salvos"
                  active={section === "salvos"}
                  sources={sources.data ?? []}
                  destinations={destinations.data ?? []}
                  routes={routes.data ?? []}
                  routesLoading={routes.isLoading}
                  routesError={routes.isError ? routes.error.message : ""}
                  sourceError={sources.isError ? sources.error.message : ""}
                  destinationError={destinations.isError ? destinations.error.message : ""}
                  preview={{ name: preview.state.name, levels: preview.state.levels, busy: preview.state.phase !== "idle" }}
                  onPreview={(id) => {
                    const source = sources.data?.find((item) => item.id === id);
                    if (source) preview.start(source.id, source.friendlyName);
                  }}
                />
              </Box>

              {section === "inputs" && (
                <>
                <ResourceWorkspace
                  kind="input"
                  apiBaseUrl={apiBaseUrl}
                  interfaces={interfaces.data?.items ?? []}
                  interfaceError={interfaces.isError ? interfaces.error.message : ""}
                  selectedInterface={sourceNetworkInterface}
                  onInterfaceChange={(value) => {
                    setSourceNetworkInterface(value);
                    setSourceMulticastInterface("");
                  }}
                  onNumberSaved={async () => { await queryClient.invalidateQueries({ queryKey: ["sources"] }); }}
                  loading={sources.isLoading}
                  error={sources.isError ? sources.error.message : ""}
                  records={sources.data ?? []}
                  previewBusy={preview.state.phase !== "idle"}
                  onPreview={(id) => {
                    const source = sources.data?.find((item) => item.id === id);
                    if (source) preview.start(source.id, source.friendlyName);
                  }}
                  saveError={
                    createSource.isError
                      ? createSource.error.message
                      : updateSource.isError
                        ? updateSource.error.message
                        : ""
                  }
                  editingId={editingSourceId}
                  onEdit={beginEdit}
                  onCancelEdit={cancelSourceEdit}
                  onDelete={async (record) => {
                    await deleteSource(record.id, record.currentRevision, apiBaseUrl);
                    await queryClient.invalidateQueries({ queryKey: ["sources"] });
                  }}
                  validationError={
                    sourceValidation.isError
                      ? sourceValidation.error.message
                      : ""
                  }
                  validatingId={
                    sourceValidation.isPending
                      ? sourceValidation.variables
                      : undefined
                  }
                  onValidate={(id) => sourceValidation.mutate(id)}
                  onSubmit={submitSource}
                  name={sourceName}
                  onNameChange={setSourceName}
                  profileKind={sourceKind}
                  onProfileKindChange={(kind) => {
                    if (kind !== sourceKind) {
                      if (kind === "wasapi_l16") {
                        setSourceDevice("");
                      } else if (kind === "alsa_l16") {
                        setSourceDevice("hw:1,0");
                      }
                      setSourceMulticastInterface("");
                      setSourceTcpControlEnabled(false);
                      setSourceGpioPayloadType(kind === "zephyr_connect_tcp" ? 99 : 25);
                      setSourceInterfaceId("");
                      setSourceAllowedAddress("");
                      setSourceAllowedPort("");
                      setSourceAudioSsrc("");
                      setSourceGpioSsrc("");
                      setSourceAutoRelearn(false);
                      setSourceGpio(undefined);
                      setSourceSoftwarePins([null, null, null, null, null]);
                      setSourceDebounceMs("0");
                      setSourceAudioBufferMs("500");
                      setSourceProviderFields(Array(7).fill(""));
                      setSourceGroupOffset("");
                      zephyrDiscovery.reset();
                    }
                    setSourceKind(kind);
                  }}
                  sourceDevice={sourceDevice}
                  onSourceDeviceChange={setSourceDevice}
                  sourceHost={sourceHost}
                  onSourceHostChange={setSourceHost}
                  sourceBindAddress={sourceBindAddress}
                  onSourceBindAddressChange={(value) => {
                    setSourceBindAddress(value);
                    if (sourceKind === "zephyr_connect_rtp") {
                      setSourceAllowedPort("");
                      setSourceAudioSsrc("");
                      setSourceGpioSsrc("");
                      setSourceAutoRelearn(false);
                      zephyrDiscovery.reset();
                    }
                  }}
                  sourcePort={sourcePort}
                  onSourcePortChange={(value) => {
                    setSourcePort(value);
                    if (sourceKind === "zephyr_connect_rtp") {
                      setSourceAllowedPort("");
                      setSourceAudioSsrc("");
                      setSourceGpioSsrc("");
                      setSourceAutoRelearn(false);
                      zephyrDiscovery.reset();
                    }
                  }}
                  sourcePayloadType={sourcePayloadType}
                  onSourcePayloadTypeChange={setSourcePayloadType}
                  sourceMulticastInterface={sourceMulticastInterface}
                  onSourceMulticastInterfaceChange={setSourceMulticastInterface}
                  sourceTcpControlEnabled={sourceTcpControlEnabled}
                  onSourceTcpControlEnabledChange={setSourceTcpControlEnabled}
                  sourceInterfaceId={sourceInterfaceId}
                  onSourceInterfaceIdChange={(value) => {
                    setSourceInterfaceId(value);
                    setSourceAllowedPort("");
                    setSourceAudioSsrc("");
                    setSourceGpioSsrc("");
                    setSourceAutoRelearn(false);
                    zephyrDiscovery.reset();
                  }}
                  sourceAllowedAddress={sourceAllowedAddress}
                  onSourceAllowedAddressChange={(value) => {
                    setSourceAllowedAddress(value);
                    setSourceAllowedPort("");
                    setSourceAudioSsrc("");
                    setSourceGpioSsrc("");
                    setSourceAutoRelearn(false);
                    zephyrDiscovery.reset();
                  }}
                  sourceAllowedPort={sourceAllowedPort}
                  sourceGpioPayloadType={sourceGpioPayloadType}
                  onSourceGpioPayloadTypeChange={(value) => {
                    setSourceGpioPayloadType(value);
                    setSourceAllowedPort("");
                    setSourceAudioSsrc("");
                    setSourceGpioSsrc("");
                    setSourceAutoRelearn(false);
                    zephyrDiscovery.reset();
                  }}
                  onSourceAllowedPortChange={(value) => {
                    setSourceAllowedPort(value);
                    setSourceAutoRelearn(false);
                    zephyrDiscovery.reset();
                  }}
                  sourceAudioSsrc={sourceAudioSsrc}
                  onSourceAudioSsrcChange={(value) => {
                    setSourceAudioSsrc(value);
                    setSourceAutoRelearn(false);
                    zephyrDiscovery.reset();
                  }}
                  sourceGpioSsrc={sourceGpioSsrc}
                  sourceAutoRelearn={sourceAutoRelearn}
                  sourceSoftwarePins={sourceSoftwarePins}
                  onSourceSoftwarePinsChange={setSourceSoftwarePins}
                  sourceDebounceMs={sourceDebounceMs}
                  onSourceDebounceMsChange={setSourceDebounceMs}
                  sourceAudioBufferMs={sourceAudioBufferMs}
                  onSourceAudioBufferMsChange={setSourceAudioBufferMs}
                  sourceProviderFields={sourceProviderFields}
                  onSourceProviderFieldsChange={setSourceProviderFields}
                  sourceGroupOffset={sourceGroupOffset}
                  onSourceGroupOffsetChange={setSourceGroupOffset}
                  onSourceGpioSsrcChange={(value) => {
                    setSourceGpioSsrc(value);
                    setSourceAutoRelearn(false);
                    zephyrDiscovery.reset();
                  }}
                  discovery={zephyrDiscovery.data}
                  discoveryError={zephyrDiscovery.error?.message ?? ""}
                  discovering={zephyrDiscovery.isPending}
                  onDiscover={() => zephyrDiscovery.mutate({
                    bindAddress: sourceBindAddress,
                    port: Number(sourcePort),
                    senderAddress: sourceAllowedAddress,
                    gpioPayloadType: sourceGpioPayloadType,
                  })}
                  onConfirmDiscovery={() => {
                    const identity = zephyrDiscovery.data;
                    if (!identity) return;
                    setSourceAllowedPort(String(identity.sourcePort));
                    setSourceAudioSsrc(String(identity.audioSsrc));
                    setSourceGpioSsrc(String(identity.gpioSsrc));
                    setSourceAutoRelearn(true);
                    zephyrDiscovery.reset();
                  }}
                  onDismissDiscovery={() => zephyrDiscovery.reset()}
                  sourceMode={sourceMode}
                  onSourceModeChange={setSourceMode}
                  sourceUri={sourceUri}
                  onSourceUriChange={setSourceUri}
                  saving={createSource.isPending || updateSource.isPending}
                />
                {gpioSource && (
                  <Paper sx={{ p: 2, mt: 2 }}>
                    <Typography variant="h6">Zephyr GPIO monitor</Typography>
                    {gpioMonitor.isError ? (
                      <Alert severity="warning">GPIO status unavailable: {gpioMonitor.error.message}</Alert>
                    ) : gpioMonitor.data ? (
                      <GpioMonitorPanel snapshot={gpioMonitor.data.snapshot} />
                    ) : (
                      <Typography>Loading GPIO status...</Typography>
                    )}
                  </Paper>
                )}
                </>
              )}

              {section === "outputs" && (
                <ResourceWorkspace
                  kind="output"
                  apiBaseUrl={apiBaseUrl}
                  interfaces={interfaces.data?.items ?? []}
                  interfaceError={interfaces.isError ? interfaces.error.message : ""}
                  selectedInterface={destinationNetworkInterface}
                  onInterfaceChange={setDestinationNetworkInterface}
                  onNumberSaved={async () => { await queryClient.invalidateQueries({ queryKey: ["destinations"] }); }}
                  loading={destinations.isLoading}
                  error={destinations.isError ? destinations.error.message : ""}
                  records={destinations.data ?? []}
                  saveError={
                    createDestination.isError
                      ? createDestination.error.message
                      : updateDestination.isError
                        ? updateDestination.error.message
                        : ""
                  }
                  editingId={editingDestinationId}
                  onEdit={beginEdit}
                  onCancelEdit={cancelDestinationEdit}
                  onDelete={async (record) => {
                    await deleteDestination(record.id, record.currentRevision, apiBaseUrl);
                    await queryClient.invalidateQueries({ queryKey: ["destinations"] });
                  }}
                  validationError={
                    destinationValidation.isError
                      ? destinationValidation.error.message
                      : ""
                  }
                  validatingId={
                    destinationValidation.isPending
                      ? destinationValidation.variables
                      : undefined
                  }
                  onValidate={(id) => destinationValidation.mutate(id)}
                  onSubmit={submitDestination}
                  name={destinationName}
                  onNameChange={setDestinationName}
                  profileKind={destinationKind}
                  onProfileKindChange={(kind) =>
                    setDestinationKind(kind as DestinationMediaProfile["kind"])
                  }
                  destinationDevice={destinationDevice}
                  onDestinationDeviceChange={setDestinationDevice}
                  destinationAddress={destinationAddress}
                  onDestinationAddressChange={setDestinationAddress}
                  destinationPort={destinationPort}
                  onDestinationPortChange={setDestinationPort}
                  destinationPayloadType={destinationPayloadType}
                  onDestinationPayloadTypeChange={setDestinationPayloadType}
                  destinationPacketTime={destinationPacketTime}
                  onDestinationPacketTimeChange={setDestinationPacketTime}
                  destinationLocation={destinationLocation}
                  onDestinationLocationChange={setDestinationLocation}
                  destinationIcecastHost={destinationIcecastHost}
                  onDestinationIcecastHostChange={setDestinationIcecastHost}
                  destinationIcecastMount={destinationIcecastMount}
                  onDestinationIcecastMountChange={setDestinationIcecastMount}
                  destinationIcecastUsername={destinationIcecastUsername}
                  onDestinationIcecastUsernameChange={setDestinationIcecastUsername}
                  destinationIcecastPassword={destinationIcecastPassword}
                  onDestinationIcecastPasswordChange={setDestinationIcecastPassword}
                  destinationIcecastCodec={destinationIcecastCodec}
                  onDestinationIcecastCodecChange={setDestinationIcecastCodec}
                  destinationMode={destinationMode}
                  onDestinationModeChange={setDestinationMode}
                  saving={
                    createDestination.isPending || updateDestination.isPending
                  }
                />
              )}

              {section === "gpio" && <GpoWorkspace apiBaseUrl={apiBaseUrl} />}
              {section === "admin" && (
                <AdminWorkspace
                  themeMode={themeMode}
                  onThemeChange={setThemeMode}
                  healthLabel={healthLabel}
                  healthy={health.isSuccess}
                  error={health.isError ? health.error.message : ""}
                  onPasswordChanged={onPasswordChanged}
                />
              )}
            </Stack>
          </Box>

          <Box
            component="footer"
            sx={{
              minHeight: 36,
              px: { xs: 2, md: 3 },
              display: "flex",
              alignItems: "center",
              justifyContent: "space-between",
              borderTop: 1,
              borderColor: "divider",
              color: "text.secondary",
            }}
          >
            <Typography variant="caption">ARC · Phase 1 preview</Typography>
            <Typography variant="caption">
              Assignment media status is shown in the workspace
            </Typography>
          </Box>
        </Box>
      </Box>
      {preview.dialog}
    </ThemeProvider>
  );
}

function NavigationItem({
  label,
  badge,
  selected,
  onClick,
}: {
  label: string;
  badge?: string;
  selected: boolean;
  onClick: () => void;
}) {
  return (
    <Button
      onClick={onClick}
      aria-current={selected ? "page" : undefined}
      sx={{
        minHeight: 38,
        px: 1.25,
        justifyContent: "flex-start",
        color: selected ? "primary.main" : "text.secondary",
        bgcolor: selected ? "action.selected" : "transparent",
        borderLeft: selected ? 2 : 2,
        borderColor: selected ? "primary.main" : "transparent",
        "&:hover": { bgcolor: "action.hover" },
      }}
    >
      <Box
        component="span"
        sx={{
          flex: 1,
          textAlign: "left",
          fontSize: 13,
          fontWeight: selected ? 600 : 400,
          whiteSpace: "nowrap",
        }}
      >
        {label}
      </Box>
      {badge && (
        <Typography variant="caption" color="text.disabled" sx={{ ml: 0.5 }}>
          {badge}
        </Typography>
      )}
    </Button>
  );
}

function WorkspaceView({
  showDiagnostics,
  sources,
  destinations,
  routes,
  routesLoading,
  routesError,
  selectedSourceId,
  selectedDestinationId,
  assignmentRequest,
  onAssignmentRequestChange,
  onSourceChange,
  onDestinationChange,
  onPlan,
  routePlan,
  sourceError,
  destinationError,
  onPreview,
  preview,
}: {
  showDiagnostics: boolean;
  sources: SourceRecord[];
  destinations: DestinationRecord[];
  routes: RouteRecord[];
  routesLoading: boolean;
  routesError: string;
  selectedSourceId: string;
  selectedDestinationId: string;
  assignmentRequest: PlanRouteAssignmentInput | undefined;
  onAssignmentRequestChange: (
    request: PlanRouteAssignmentInput | undefined,
  ) => void;
  onSourceChange: (id: string) => void;
  onDestinationChange: (id: string) => void;
  onPlan: (event: FormEvent<HTMLFormElement>) => void;
  routePlan: UseMutationResult<
    RoutePlan,
    Error,
    { source: SourceMediaProfile; destination: DestinationMediaProfile }
  >;
  sourceError: string;
  destinationError: string;
  onPreview: (sourceId: string) => void;
  preview: { name: string; levels: StereoLevels; busy: boolean };
}) {
  const selectedSource = sources.find((source) => source.id === selectedSourceId);
  const selectedDestination = destinations.find(
    (destination) => destination.id === selectedDestinationId,
  );
  const queryClient = useQueryClient();
  const activePipelineId = assignmentRequest?.pipelineId;
  const capacityRequestId = assignmentRequest?.capacityRequestId;
  const [allowWaiting, setAllowWaiting] = useState(!!assignmentRequest?.allowWaiting);
  const resultMatchesSelection =
    selectedSource !== undefined &&
    selectedDestination !== undefined &&
    routePlan.variables !== undefined &&
    JSON.stringify(routePlan.variables.source) === JSON.stringify(selectedSource.configuration) &&
    JSON.stringify(routePlan.variables.destination) === JSON.stringify(selectedDestination.configuration);
  const assignmentPlan = useMutation({
    mutationFn: (input: PlanRouteAssignmentInput) =>
      planRouteAssignment(input, apiBaseUrl),
    onSuccess: (result, input) => {
      if (result.requestId) {
        queryClient.setQueryData(["capacity-request", result.requestId], result);
        onAssignmentRequestChange({ ...input, capacityRequestId: result.requestId });
      } else {
        onAssignmentRequestChange(result.assignment ? input : undefined);
      }
    },
  });
  const capacityStatus = useQuery({
    queryKey: ["capacity-request", capacityRequestId],
    queryFn: () => fetchCapacityRequest(capacityRequestId!, apiBaseUrl),
    enabled: capacityRequestId !== undefined,
    refetchInterval: (query) =>
      !query.state.data || query.state.data.state === "waiting" ? 1000 : false,
    retry: false,
  });
  const cancelWait = useMutation({
    mutationFn: (id: string) => cancelCapacityRequest(id, apiBaseUrl),
    onSuccess: (result, id) => {
      queryClient.setQueryData(["capacity-request", id], result);
    },
    onError: (_error, id) => {
      void queryClient.invalidateQueries({ queryKey: ["capacity-request", id] });
    },
  });
  const waitResult = capacityRequestId ? capacityStatus.data : undefined;
  const waitPending = !!assignmentRequest?.allowWaiting &&
    (!capacityRequestId || !waitResult || waitResult.state === "waiting");
  const pipelineAssignment = useQuery({
    queryKey: ["pipeline-assignment", activePipelineId],
    queryFn: () => {
      if (!activePipelineId) {
        throw new Error("Pipeline ID is required to fetch an assignment");
      }
      return fetchPipelineAssignment(activePipelineId, apiBaseUrl);
    },
    enabled:
      activePipelineId !== undefined &&
      !assignmentPlan.isPending &&
      (!assignmentRequest?.allowWaiting || waitResult?.state === "planned") &&
      (assignmentPlan.isIdle ||
        assignmentPlan.isError ||
        assignmentPlan.data?.assignment != null ||
        waitResult?.state === "planned"),
    refetchInterval: (query) =>
      query.state.data?.observedState === "starting" ||
      query.state.data?.observedState === "stopping"
        ? 1500
        : false,
  });
  const start = useMutation({
    mutationFn: (input: {
      pipelineId: string;
      assignmentId: string;
      generation: number;
    }) =>
      startAssignmentRequest(input.assignmentId, input.generation, apiBaseUrl),
    onSuccess: async (snapshot, input) => {
      queryClient.setQueryData(
        ["pipeline-assignment", input.pipelineId],
        snapshot,
      );
      await invalidateResourceRecords();
    },
    onError: async (_error, input) => {
      await Promise.all([
        queryClient.invalidateQueries({
          queryKey: ["pipeline-assignment", input.pipelineId],
        }),
        invalidateResourceRecords(),
      ]);
    },
  });
  const stop = useMutation({
    mutationFn: (input: {
      pipelineId: string;
      assignmentId: string;
      generation: number;
    }) =>
      stopAssignmentRequest(input.assignmentId, input.generation, apiBaseUrl),
    onSuccess: async (snapshot, input) => {
      queryClient.setQueryData(
        ["pipeline-assignment", input.pipelineId],
        snapshot,
      );
      await invalidateResourceRecords();
    },
    onError: async (_error, input) => {
      await Promise.all([
        queryClient.invalidateQueries({
          queryKey: ["pipeline-assignment", input.pipelineId],
        }),
        invalidateResourceRecords(),
      ]);
    },
  });
  const cancel = useMutation({
    mutationFn: (input: {
      pipelineId: string;
      assignmentId: string;
      generation: number;
    }) =>
      cancelAssignmentRequest(
        input.assignmentId,
        input.generation,
        apiBaseUrl,
      ),
    onSuccess: async (_result, input) => {
      await Promise.all([
        queryClient.invalidateQueries({
          queryKey: ["pipeline-assignment", input.pipelineId],
        }),
        invalidateResourceRecords(),
      ]);
    },
    onError: async (_error, input) => {
      await Promise.all([
        queryClient.invalidateQueries({
          queryKey: ["pipeline-assignment", input.pipelineId],
        }),
        invalidateResourceRecords(),
      ]);
    },
  });
  const lifecycleActionPending =
    start.isPending || stop.isPending || cancel.isPending;
  const assignmentVariables =
    assignmentPlan.variables ?? assignmentRequest;
  const assignmentPlanMatchesSelection =
    selectedSource !== undefined &&
    selectedDestination !== undefined &&
    assignmentVariables !== undefined &&
    assignmentVariables.sourceId === selectedSource.id &&
    assignmentVariables.sourceRevision === selectedSource.currentRevision &&
    assignmentVariables.destinationId === selectedDestination.id &&
    assignmentVariables.destinationRevision ===
      selectedDestination.currentRevision;
  const assignmentPlanResult = capacityRequestId
    ? waitResult
    : assignmentPlanMatchesSelection ? assignmentPlan.data : undefined;
  const currentAssignment =
    activePipelineId !== undefined &&
    pipelineAssignment.data?.assignment.pipelineId === activePipelineId
      ? pipelineAssignment.data
      : undefined;
  const currentAssignmentIsTerminal =
    currentAssignment !== undefined &&
    ((currentAssignment.desiredState === "stopped" &&
      currentAssignment.observedState === "stopped") ||
      (currentAssignment.desiredState === "cancelled" &&
        currentAssignment.observedState === "cancelled"));
  const assignmentNotFound =
    pipelineAssignment.error instanceof ApiRequestError &&
    pipelineAssignment.error.status === 404;
  const assignmentStatusUnknown =
    activePipelineId !== undefined &&
    pipelineAssignment.isError &&
    !assignmentNotFound &&
    assignmentPlanResult?.state !== "unavailable" &&
    assignmentPlanResult?.state !== "cancelled";
  const canCreateAssignment =
    selectedSource?.lifecycle === "validated" &&
    selectedDestination?.lifecycle === "validated" &&
    !assignmentPlan.isPending &&
    !waitPending &&
    (activePipelineId === undefined ||
      assignmentPlanResult?.state === "unavailable" ||
      assignmentPlanResult?.state === "cancelled" ||
      !pipelineAssignment.isFetching) &&
    !assignmentStatusUnknown &&
    (!currentAssignment || currentAssignmentIsTerminal) &&
    (assignmentPlanResult?.assignment == null ||
      currentAssignmentIsTerminal);

  async function invalidateResourceRecords() {
    await Promise.all([
      queryClient.invalidateQueries({ queryKey: ["sources"] }),
      queryClient.invalidateQueries({ queryKey: ["destinations"] }),
      queryClient.invalidateQueries({ queryKey: ["routes"] }),
    ]);
  }

  function submitAssignment() {
    if (
      !selectedSource ||
      !selectedDestination ||
      selectedSource.lifecycle !== "validated" ||
      selectedDestination.lifecycle !== "validated"
    ) {
      return;
    }

    const previousAttempt =
      assignmentPlan.variables ?? assignmentRequest;
    const retryingSamePlan =
      !currentAssignmentIsTerminal &&
      !capacityRequestId &&
      assignmentPlanResult?.state !== "unavailable" &&
      assignmentPlanResult?.state !== "cancelled" &&
      previousAttempt?.sourceId === selectedSource.id &&
      previousAttempt.sourceRevision === selectedSource.currentRevision &&
      previousAttempt.destinationId === selectedDestination.id &&
      previousAttempt.destinationRevision ===
        selectedDestination.currentRevision;
    const pipelineId = retryingSamePlan && previousAttempt
      ? previousAttempt.pipelineId
      : createPipelineId();
    const idempotencyKey = retryingSamePlan && previousAttempt
      ? previousAttempt.idempotencyKey
      : createPipelineId();
    const input: PlanRouteAssignmentInput = {
      pipelineId,
      idempotencyKey,
      sourceId: selectedSource.id,
      sourceRevision: selectedSource.currentRevision,
      destinationId: selectedDestination.id,
      destinationRevision: selectedDestination.currentRevision,
      ...(retryingSamePlan && previousAttempt?.allowWaiting
        ? { allowWaiting: true }
        : allowWaiting ? { allowWaiting: true } : {}),
    };
    onAssignmentRequestChange(input);
    assignmentPlan.mutate(input);
  }

  return (
    <Stack spacing={2.5}>
      <Box hidden={showDiagnostics}>
      <RoutingWorkspace
        apiBaseUrl={apiBaseUrl}
        mode="routes"
        sources={sources}
        destinations={destinations}
        routes={routes}
        routesLoading={routesLoading}
        routesError={routesError}
        sourceError={sourceError}
        destinationError={destinationError}
        onPreview={onPreview}
        preview={preview}
        onSelect={(sourceId, destinationId) => {
          onSourceChange(sourceId);
          onDestinationChange(destinationId);
        }}
      />
      </Box>
      <Accordion hidden={!showDiagnostics}>
        <AccordionSummary>Worker assignment and routing diagnostics</AccordionSummary>
        <AccordionDetails>
          <Stack spacing={2.5}>
      <Card>
        <CardContent>
          <Stack
            component="form"
            spacing={2}
            onSubmit={onPlan}
          >
            <Box>
              <Typography variant="h6" component="h2">
                Check media compatibility
              </Typography>
              <Typography variant="body2" color="text.secondary">
                Preview a supported path without creating or activating a route.
              </Typography>
            </Box>
            {sourceError && (
              <Alert severity="error">
                Inputs could not be loaded: {sourceError}
              </Alert>
            )}
            {destinationError && (
              <Alert severity="error">
                Outputs could not be loaded: {destinationError}
              </Alert>
            )}
            {sources.length === 0 || destinations.length === 0 ? (
              <Alert severity="info">
                Add at least one input and one output before checking a media
                path.
              </Alert>
            ) : (
              <Box
                sx={{
                  display: "grid",
                  gridTemplateColumns: { xs: "1fr", md: "1fr 1fr auto" },
                  gap: 2,
                  alignItems: "center",
                }}
              >
                <TextField
                  select
                  label="Input"
                  value={selectedSourceId}
                  onChange={(event) => onSourceChange(event.target.value)}
                  required
                >
                  {sources.map((source) => (
                    <MenuItem key={source.id} value={source.id}>
                      {source.friendlyName} · {source.configuration.kind}
                    </MenuItem>
                  ))}
                </TextField>
                <TextField
                  select
                  label="Output"
                  value={selectedDestinationId}
                  onChange={(event) => onDestinationChange(event.target.value)}
                  required
                >
                  {destinations.map((destination) => (
                    <MenuItem key={destination.id} value={destination.id}>
                      {destination.friendlyName} ·{" "}
                      {destination.configuration.kind}
                    </MenuItem>
                  ))}
                </TextField>
                <Button
                  type="submit"
                  variant="contained"
                  disabled={routePlan.isPending}
                >
                  Check path
                </Button>
              </Box>
            )}
            {routePlan.isError && resultMatchesSelection && (
              <Alert severity="error">
                Path check failed: {routePlan.error.message}
              </Alert>
            )}
            {routePlan.isSuccess && resultMatchesSelection && (
              <Alert severity="success">
                Compatible path: {routePlan.data.mediaPath}. This is a plan
                only; no worker capacity was checked or reserved, and no media
                is flowing.
                {routePlan.data.estimate ? (
                  <>
                    <br />
                    Provisional, uncalibrated estimate: {routePlan.data.estimate.capacityUnits} capacity
                    units. Payload rate: input{" "}
                    {routePlan.data.estimate.ingressPayloadBitsPerSecond === null
                      ? "unknown"
                      : `${routePlan.data.estimate.ingressPayloadBitsPerSecond.toLocaleString()} bits/s`}
                    ; output{" "}
                    {routePlan.data.estimate.egressPayloadBitsPerSecond === null
                      ? "unknown"
                      : `${routePlan.data.estimate.egressPayloadBitsPerSecond.toLocaleString()} bits/s`}.
                    Rates exclude protocol overhead.
                  </>
                ) : (
                  <>
                    <br />
                    Resource estimate unavailable from this API version.
                  </>
                )}
              </Alert>
            )}
          </Stack>
        </CardContent>
      </Card>

      <Card>
        <CardContent>
          <Stack spacing={2}>
            <Box>
              <Typography variant="h6" component="h2">
                Worker assignment
              </Typography>
              <Typography variant="body2" color="text.secondary">
                Reserve capacity for the selected validated input and output,
                then Start or Stop it; unstarted assignments can be cancelled.
                Planning alone does not start media. New plans are rejected
                while that destination has a planned or non-stopped assignment.
                Use the crosspoint Take menu to replace an occupied route;
                direct assignment planning does not switch routes.
              </Typography>
            </Box>
            {(selectedSource?.lifecycle !== "validated" ||
              selectedDestination?.lifecycle !== "validated") && (
              <Alert severity="info">
                Validate the selected input and output before assigning a
                worker.
              </Alert>
            )}
            <FormControlLabel
              control={
                <Switch
                  checked={allowWaiting}
                  onChange={(_, checked) => setAllowWaiting(checked)}
                  disabled={waitPending || assignmentPlan.isPending}
                />
              }
              label="Wait up to five minutes for capacity (strict FIFO)"
            />
            {selectedSource && selectedDestination && (
              <Button
                variant="contained"
                onClick={submitAssignment}
                disabled={!canCreateAssignment}
              >
                {assignmentPlan.isPending
                  ? "Assigning…"
                  : assignmentPlanResult?.state === "unavailable"
                    ? "Retry worker assignment"
                    : "Reserve worker and plan"}
              </Button>
            )}
            {assignmentRequest?.allowWaiting && !capacityRequestId &&
              !assignmentPlan.isPending && (
                <Alert severity="warning" action={<Stack direction="row">
                  <Button color="inherit" size="small" onClick={() => assignmentPlan.mutate(assignmentRequest)}>
                    Recover request
                  </Button>
                  {assignmentPlan.error instanceof ApiRequestError &&
                    [400, 404, 409, 422].includes(assignmentPlan.error.status) && (
                      <Button color="inherit" size="small" onClick={() => {
                        onAssignmentRequestChange(undefined);
                        assignmentPlan.reset();
                      }}>Clear rejected request</Button>
                    )}
                </Stack>}>
                  The wait request outcome is unknown. Recover it using the same
                  idempotency key before creating another request.
                </Alert>
              )}
            {capacityRequestId && waitPending && (
              <Alert severity={capacityStatus.isError ? "warning" : "info"} action={
                <Button color="inherit" size="small" disabled={cancelWait.isPending}
                  onClick={() => cancelWait.mutate(capacityRequestId)}>
                  Cancel wait
                </Button>
              }>
                Waiting for capacity, request {capacityRequestId}
                {waitResult?.expiresAt ? `, expires ${new Date(waitResult.expiresAt).toLocaleString()}` : ""}.
                {capacityStatus.isError ? " Status refresh failed; retrying." : " The queue is strict FIFO."}
                {cancelWait.isError ? ` Cancellation failed: ${cancelWait.error.message}` : ""}
              </Alert>
            )}
            {capacityRequestId && capacityStatus.error instanceof ApiRequestError &&
              capacityStatus.error.status === 404 && (
                <Alert severity="warning" action={<Button color="inherit" size="small"
                  onClick={() => {
                    onAssignmentRequestChange(undefined);
                    assignmentPlan.reset();
                  }}>Clear local request</Button>}>
                  This request was not found or has been purged. Clearing it does
                  not create a new request.
                </Alert>
              )}
            {assignmentPlanResult?.state === "cancelled" && (
              <Alert severity="info">Capacity wait cancelled. No reservation was created.</Alert>
            )}
            {assignmentPlan.isError && assignmentPlanMatchesSelection && (
              <Alert
                severity="error"
                action={
                  <Button
                    color="inherit"
                    size="small"
                    onClick={() => assignmentRequest?.allowWaiting
                      ? assignmentPlan.mutate(assignmentRequest)
                      : void pipelineAssignment.refetch()}
                  >
                    Check status
                  </Button>
                }
              >
                Assignment request failed: {assignmentPlan.error.message}.{" "}
                {assignmentRequest?.allowWaiting
                ? "Recover the wait request using its original key."
                : currentAssignment
                  ? "A persisted assignment was found and loaded."
                  : "The same pipeline ID is being checked for a committed assignment."}
                {pipelineAssignment.isError
                  ? ` Lookup failed: ${pipelineAssignment.error.message}`
                  : ""}
              </Alert>
            )}
            {assignmentPlanResult?.state === "unavailable" && (
              <Alert severity="warning">
                {assignmentPlanResult.reason === "expired"
                  ? "Capacity wait expired. It will not retry automatically."
                  : `No eligible worker could be assigned.${assignmentPlanResult.reason ? ` Reason: ${assignmentPlanResult.reason}.` : ""}`}
                {assignmentPlanResult.rejections.length > 0
                  ? ` ${assignmentPlanResult.rejections
                      .map(
                        (rejection) =>
                          `${rejection.workerId}: ${rejection.reason}`,
                      )
                      .join("; ")}`
                  : " Check worker readiness and available capacity before retrying."}
              </Alert>
            )}
            {activePipelineId !== undefined &&
              pipelineAssignment.isError &&
              !assignmentPlan.isError &&
              !waitPending &&
              assignmentPlanResult?.state !== "unavailable" &&
              assignmentPlanResult?.state !== "cancelled" &&
              assignmentPlanResult?.assignment == null && (
                <Alert
                  severity={assignmentStatusUnknown ? "error" : "info"}
                  action={
                    <Button
                      color="inherit"
                      size="small"
                      onClick={() => void pipelineAssignment.refetch()}
                    >
                      Check status
                    </Button>
                  }
                >
                  Could not confirm pipeline {activePipelineId}:{" "}
                  {pipelineAssignment.error.message}.{" "}
                  {assignmentStatusUnknown
                    ? "New assignments are blocked until status is confirmed."
                    : "Check status; if no assignment exists, retry using this pipeline ID."}
                </Alert>
              )}
            {assignmentPlanResult?.assignment && !currentAssignment && (
              <Alert
                severity={
                  pipelineAssignment.isError ? "error" : "info"
                }
              >
                {pipelineAssignment.isError
                  ? `Could not read assignment status: ${pipelineAssignment.error.message}`
                  : "Assignment created; loading its current status…"}
              </Alert>
            )}
            {currentAssignment && (
              <Stack spacing={1.5}>
                {!assignmentPlanMatchesSelection && (
                  <Alert severity="info">
                    This assignment uses its pinned route revisions, which
                    differ from the currently selected profiles. Stop it before
                    creating another assignment.
                  </Alert>
                )}
                <Alert
                  severity={
                    currentAssignment.observedState === "running"
                      ? "success"
                      : currentAssignment.observedState === "failed"
                        ? "error"
                        : "info"
                  }
                >
                  Assignment {currentAssignment.assignment.id} · generation{" "}
                  {currentAssignment.assignment.generation} · worker{" "}
                  {currentAssignment.assignment.workerId}
                  <br />
                  Desired: {currentAssignment.desiredState} · Observed:{" "}
                  {currentAssignment.observedState}
                </Alert>
                {pipelineAssignment.isError && (
                  <Alert severity="error">
                    Assignment refresh failed: {pipelineAssignment.error.message}
                  </Alert>
                )}
                {start.isError &&
                  start.variables?.pipelineId === activePipelineId && (
                    <Alert severity="error">
                      Start request failed: {start.error.message}. The displayed
                      state is refreshed before retrying.
                    </Alert>
                  )}
                {stop.isError &&
                  stop.variables?.pipelineId === activePipelineId && (
                    <Alert severity="error">
                      Stop request failed: {stop.error.message}. Capacity remains
                      reserved until the worker acknowledges Stop.
                    </Alert>
                  )}
                {cancel.isError &&
                  cancel.variables?.pipelineId === activePipelineId && (
                    <Alert severity="error">
                      Cancel request failed: {cancel.error.message}.
                    </Alert>
                  )}
                <Stack direction="row" spacing={1}>
                  {(currentAssignment.desiredState === "planned" ||
                    (currentAssignment.desiredState === "running" &&
                      currentAssignment.observedState === "starting")) && (
                    <Button
                      variant="contained"
                      disabled={lifecycleActionPending}
                      onClick={() =>
                        start.mutate({
                          pipelineId: currentAssignment.assignment.pipelineId,
                          assignmentId: currentAssignment.assignment.id,
                          generation: currentAssignment.assignment.generation,
                        })
                      }
                    >
                      {currentAssignment.observedState === "starting"
                        ? "Retry Start"
                        : "Start"}
                    </Button>
                  )}
                  {(currentAssignment.desiredState === "running" ||
                    (currentAssignment.desiredState === "stopped" &&
                      currentAssignment.observedState === "stopping")) && (
                    <Button
                      variant="outlined"
                      color="warning"
                      disabled={lifecycleActionPending}
                      onClick={() =>
                        stop.mutate({
                          pipelineId: currentAssignment.assignment.pipelineId,
                          assignmentId: currentAssignment.assignment.id,
                          generation: currentAssignment.assignment.generation,
                        })
                      }
                    >
                      {currentAssignment.observedState === "stopping"
                        ? "Retry Stop"
                        : "Stop"}
                    </Button>
                  )}
                  {currentAssignment.desiredState === "planned" &&
                    currentAssignment.observedState === "not_started" && (
                      <Button
                        variant="outlined"
                        color="error"
                        disabled={lifecycleActionPending}
                        onClick={() =>
                          cancel.mutate({
                            pipelineId:
                              currentAssignment.assignment.pipelineId,
                            assignmentId: currentAssignment.assignment.id,
                            generation:
                              currentAssignment.assignment.generation,
                          })
                        }
                      >
                        Cancel unstarted assignment
                      </Button>
                    )}
                </Stack>
              </Stack>
            )}
          </Stack>
        </CardContent>
      </Card>
          </Stack>
        </AccordionDetails>
      </Accordion>
    </Stack>
  );
}

type ResourceWorkspaceProps =
  | {
      kind: "input";
      loading: boolean;
      error: string;
      records: SourceRecord[];
      previewBusy: boolean;
      onPreview: (sourceId: string) => void;
      onDelete: (record: SourceRecord | DestinationRecord) => Promise<void>;
      saveError: string;
      editingId?: string;
      onEdit: (record: SourceRecord | DestinationRecord) => void;
      onCancelEdit: () => void;
      validationError: string;
      validatingId?: string;
      onValidate: (id: string) => void;
      onSubmit: (event: FormEvent<HTMLFormElement>) => void;
      name: string;
      onNameChange: (value: string) => void;
      profileKind: SourceMediaProfile["kind"];
      onProfileKindChange: (kind: SourceMediaProfile["kind"]) => void;
      sourceDevice: string;
      onSourceDeviceChange: (value: string) => void;
      sourceUri: string;
      onSourceUriChange: (value: string) => void;
      sourceHost: string;
      onSourceHostChange: (value: string) => void;
      sourceBindAddress: string;
      onSourceBindAddressChange: (value: string) => void;
      sourcePort: string;
      onSourcePortChange: (value: string) => void;
      sourcePayloadType: string;
      onSourcePayloadTypeChange: (value: string) => void;
      sourceMulticastInterface: string;
      onSourceMulticastInterfaceChange: (value: string) => void;
      sourceTcpControlEnabled: boolean;
      onSourceTcpControlEnabledChange: (value: boolean) => void;
      sourceInterfaceId: string;
      onSourceInterfaceIdChange: (value: string) => void;
      sourceAllowedAddress: string;
      onSourceAllowedAddressChange: (value: string) => void;
      sourceAllowedPort: string;
      sourceGpioPayloadType: number;
      onSourceGpioPayloadTypeChange: (value: number) => void;
      onSourceAllowedPortChange: (value: string) => void;
      sourceAudioSsrc: string;
      onSourceAudioSsrcChange: (value: string) => void;
      sourceGpioSsrc: string;
      sourceAutoRelearn: boolean;
      sourceSoftwarePins: (number | null)[];
      onSourceSoftwarePinsChange: (value: (number | null)[]) => void;
      sourceDebounceMs: string;
      onSourceDebounceMsChange: (value: string) => void;
      sourceAudioBufferMs: string;
      onSourceAudioBufferMsChange: (value: string) => void;
      sourceProviderFields: string[];
      onSourceProviderFieldsChange: (value: string[]) => void;
      sourceGroupOffset: string;
      onSourceGroupOffsetChange: (value: string) => void;
      onSourceGpioSsrcChange: (value: string) => void;
      discovery?: ZephyrDiscoveredIdentity;
      discoveryError: string;
      discovering: boolean;
      onDiscover: () => void;
      onConfirmDiscovery: () => void;
      onDismissDiscovery: () => void;
      sourceMode: "caller" | "listener";
      onSourceModeChange: (value: "caller" | "listener") => void;
      saving: boolean;
    }
  | {
      kind: "output";
      loading: boolean;
      error: string;
      records: DestinationRecord[];
      onDelete: (record: SourceRecord | DestinationRecord) => Promise<void>;
      saveError: string;
      editingId?: string;
      onEdit: (record: SourceRecord | DestinationRecord) => void;
      onCancelEdit: () => void;
      validationError: string;
      validatingId?: string;
      onValidate: (id: string) => void;
      onSubmit: (event: FormEvent<HTMLFormElement>) => void;
      name: string;
      onNameChange: (value: string) => void;
      profileKind: DestinationMediaProfile["kind"];
      onProfileKindChange: (kind: DestinationMediaProfile["kind"]) => void;
      destinationDevice: string;
      onDestinationDeviceChange: (value: string) => void;
      destinationAddress: string;
      onDestinationAddressChange: (value: string) => void;
      destinationPort: string;
      onDestinationPortChange: (value: string) => void;
      destinationPayloadType: string;
      onDestinationPayloadTypeChange: (value: string) => void;
      destinationPacketTime: string;
      onDestinationPacketTimeChange: (value: string) => void;
      destinationLocation: string;
      onDestinationLocationChange: (value: string) => void;
      destinationIcecastHost: string;
      onDestinationIcecastHostChange: (value: string) => void;
      destinationIcecastMount: string;
      onDestinationIcecastMountChange: (value: string) => void;
      destinationIcecastUsername: string;
      onDestinationIcecastUsernameChange: (value: string) => void;
      destinationIcecastPassword: string;
      onDestinationIcecastPasswordChange: (value: string) => void;
      destinationIcecastCodec: "aac" | "mp3" | "opus";
      onDestinationIcecastCodecChange: (value: "aac" | "mp3" | "opus") => void;
      destinationMode: "caller" | "listener";
      onDestinationModeChange: (value: "caller" | "listener") => void;
      saving: boolean;
    };

function ResourceWorkspace(props: ResourceWorkspaceProps & {
  apiBaseUrl: string;
  onNumberSaved: () => Promise<void>;
  interfaces: { name: string; workers: string[] }[];
  interfaceError: string;
  selectedInterface: string;
  onInterfaceChange: (value: string) => void;
}) {
  const isInput = props.kind === "input";
  const label = isInput ? "Input" : "Output";
  const [creating, setCreating] = useState(false);
  const [deleting, setDeleting] = useState<SourceRecord | DestinationRecord>();
  const remove = useMutation({
    mutationFn: props.onDelete,
    onSuccess: () => {
      setDeleting(undefined);
      props.onCancelEdit();
    },
  });
  const busy = props.saving || remove.isPending || !!props.validatingId ||
    (props.kind === "input" && props.discovering);
  const arrow = <span aria-hidden="true">&#9662;</span>;
  const editor = (readOnly: boolean) => (
    <Stack component="form" spacing={2} onSubmit={props.onSubmit}>
      {readOnly && (
        <Alert severity="info">
          This {props.kind} is enabled. Unroute all assignments using it before
          editing or deleting. Opening this editor does not stop media.
        </Alert>
      )}
      <TextField
        label="Friendly name"
        value={props.name}
        onChange={(event) => props.onNameChange(event.target.value)}
        required
        disabled={readOnly || busy}
        inputProps={{ maxLength: 120 }}
      />
      {isInput ? (
        <SourceFields {...props} disabled={readOnly || busy} />
      ) : (
        <DestinationFields {...props} disabled={readOnly || busy} />
      )}
      {["srt_mpeg_ts", "udp_mpeg_ts", "rtp_mp2t", "rtp_l16", "rtp_l24"].includes(props.profileKind) && (
        <>
          {props.interfaceError && <Alert severity="error">Network interfaces could not be loaded: {props.interfaceError}</Alert>}
          <TextField select label="Network interface" disabled={readOnly || busy}
            value={props.selectedInterface} onChange={(event) => props.onInterfaceChange(event.target.value)}
            helperText={props.kind === "input"
              ? "Automatic uses system routing. Strict selection currently requires Linux. For multicast, use the group as the bind address."
              : "Automatic uses system routing. Strict selection currently requires Linux; matching names may be on different networks."}>
            <MenuItem value="">Automatic</MenuItem>
            {props.selectedInterface && !props.interfaces.some((item) => item.name === props.selectedInterface) && (
              <MenuItem value={props.selectedInterface}>{props.selectedInterface} (not currently available)</MenuItem>
            )}
            {props.interfaces.map((item) => (
              <MenuItem key={item.name} value={item.name}>{item.name} ({item.workers.join(", ")})</MenuItem>
            ))}
          </TextField>
        </>
      )}
      {props.saveError && (
        <Alert severity="error">{label} could not be saved: {props.saveError}</Alert>
      )}
      <Stack direction="row" spacing={1} useFlexGap flexWrap="wrap">
        <Button type="submit" variant="contained" disabled={readOnly || busy ||
          (props.kind === "input" && props.profileKind === "zephyr_connect_rtp" &&
            (!zephyrIdentityConfirmed(props.sourceAllowedPort, props.sourceAudioSsrc,
              props.sourceGpioSsrc, props.discovery) ||
              !validGpioProviderFields(props.sourceProviderFields, props.sourceGroupOffset) ||
              !validZephyrAudioBuffer(props.sourceAudioBufferMs) ||
              (props.sourceSoftwarePins.some((pin) => pin !== null) &&
                !validSoftwareGpioDebounce(props.sourceDebounceMs))))}>
          {props.saving ? "Saving..." : props.editingId
            ? `Save ${props.kind} changes` : `Create ${props.kind}`}
        </Button>
        {props.editingId && (
          <Button type="button" disabled={busy} onClick={props.onCancelEdit}>Cancel</Button>
        )}
      </Stack>
    </Stack>
  );
  return (
    <Stack spacing={2.5}>
      <Alert severity="info">
        Configuration checks run automatically when you save.
        Saving does not test the connection or start audio.
        Active means the configuration is ready for routing, not that audio is
        flowing. Expand a row to edit or delete it. Resources in use
        cannot have media configuration edited or be deleted.
        Routing numbers can be changed without stopping audio;
        referenced resources cannot be deleted, including those retained in
        route history or salvos.
      </Alert>
      <Accordion
        expanded={creating && !props.editingId}
        onChange={(_, expanded) => {
          setCreating(expanded);
          if (expanded && props.editingId) props.onCancelEdit();
        }}
        disableGutters
      >
        <AccordionSummary expandIcon={arrow} disabled={busy}>
          <Typography variant="h6" component="span">New {props.kind}</Typography>
        </AccordionSummary>
        <AccordionDetails>
          {creating && !props.editingId && editor(false)}
        </AccordionDetails>
      </Accordion>
      <Card>
        <CardContent>
          <Stack spacing={2}>
            <Stack direction="row" justifyContent="space-between" alignItems="center">
              <Typography variant="h6" component="h2">
                Configured {isInput ? "inputs" : "outputs"}
              </Typography>
              <Chip size="small" label={props.records.length} />
            </Stack>
            {props.error && (
              <Alert severity="error">{label}s could not be loaded: {props.error}</Alert>
            )}
            {props.validationError && (
              <Alert severity="error">Validation failed: {props.validationError}</Alert>
            )}
            {props.loading ? (
              <Alert severity="info">Loading {props.kind}s...</Alert>
            ) : props.records.length === 0 ? (
              <Typography color="text.secondary">No {props.kind}s configured yet.</Typography>
            ) : props.records.map((record) => (
              <Box key={record.id} sx={{ position: "relative" }}>
              <Accordion
                sx={{ flex: 1, minWidth: 0 }}
                disableGutters
                expanded={props.editingId === record.id}
                onChange={(_, expanded) => {
                  setCreating(false);
                  if (expanded) props.onEdit(record);
                  else props.onCancelEdit();
                }}
              >
                <AccordionSummary
                  sx={{ pr: props.kind === "input" ? 13 : 2 }}
                  expandIcon={arrow}
                  disabled={busy}
                  aria-label={`Edit ${props.kind} ${record.friendlyName}`}
                >
                  <ResourceRow record={record} />
                </AccordionSummary>
                <AccordionDetails>
                  {props.editingId === record.id && (
                    <Stack spacing={2}>
                      <AutomationNumberEditor
                        key={record.id}
                        kind={props.kind}
                        record={record}
                        apiBaseUrl={props.apiBaseUrl}
                        onSaved={props.onNumberSaved}
                      />
                      {editor(record.desiredState !== "disabled")}
                      <Stack direction="row" spacing={1}>
                        {record.lifecycle === "draft" && (
                          <Button
                            variant="outlined"
                            disabled={busy}
                            onClick={() => props.onValidate(record.id)}
                            aria-label={`Validate ${props.kind} ${record.friendlyName}`}
                          >
                            {props.validatingId === record.id ? "Validating..." : "Validate saved revision"}
                          </Button>
                        )}
                        <Button
                          color="error"
                          disabled={record.desiredState !== "disabled" || busy}
                          onClick={() => { remove.reset(); setDeleting(record); }}
                          aria-label={`Delete ${props.kind} ${record.friendlyName}`}
                        >Delete</Button>
                      </Stack>
                    </Stack>
                  )}
                </AccordionDetails>
              </Accordion>
              {props.kind === "input" && (
                <Button variant="outlined" size="small" sx={{ position: "absolute", top: 10, right: 36 }} disabled={props.previewBusy} onClick={() => props.onPreview(record.id)}
                  aria-label={`Preview input ${record.friendlyName}`}>Preview</Button>
              )}
              </Box>
            ))}
          </Stack>
        </CardContent>
      </Card>
      <Dialog
        open={!!deleting}
        onClose={() => { if (!remove.isPending) setDeleting(undefined); }}
        aria-labelledby="delete-resource-title"
      >
        <DialogTitle id="delete-resource-title">Delete {props.kind}?</DialogTitle>
        <DialogContent>
          <DialogContentText>
            Permanently delete {deleting?.friendlyName}? This cannot be undone.
            Only unused resources can be deleted; routes, history, assignments,
            signals and saved salvos prevent deletion.
          </DialogContentText>
          {remove.isError && (
            <Alert severity="error" sx={{ mt: 2 }}>
              {remove.error instanceof ApiRequestError && remove.error.status === 409
                ? "Deletion blocked: the resource changed, is enabled, or is referenced. Reload it and check active routes, history and salvos."
                : `Deletion failed: ${remove.error.message}`}
            </Alert>
          )}
        </DialogContent>
        <DialogActions>
          <Button disabled={remove.isPending} onClick={() => setDeleting(undefined)}>Cancel</Button>
          <Button
            color="error"
            disabled={remove.isPending || !deleting}
            onClick={() => { if (deleting) remove.mutate(deleting); }}
          >{remove.isPending ? "Deleting..." : `Delete ${props.kind}`}</Button>
        </DialogActions>
      </Dialog>
    </Stack>
  );
}

export function SourceFields(
  props: Extract<ResourceWorkspaceProps, { kind: "input" }> & { disabled: boolean },
) {
  return (
    <>
      <TextField
        select
        label="Input profile"
        disabled={props.disabled}
        value={props.profileKind}
        onChange={(event) =>
          props.onProfileKindChange(
            event.target.value as SourceMediaProfile["kind"],
          )
        }
      >
        <MenuItem value="srt_mpeg_ts">SRT MPEG-TS</MenuItem>
        <MenuItem value="rtp_l16">RTP L16</MenuItem>
        <MenuItem value="rtp_l24">RTP L24</MenuItem>
        <MenuItem value="udp_mpeg_ts">UDP MPEG-TS</MenuItem>
        <MenuItem value="hls">HLS</MenuItem>
        <MenuItem value="icecast">Icecast</MenuItem>
        <MenuItem value="alsa_l16">ALSA</MenuItem>
        <MenuItem value="wasapi_l16">WASAPI</MenuItem>
        <MenuItem value="zephyr_connect_rtp">Zephyr Connect (UDP/RTP)</MenuItem>
        <MenuItem value="zephyr_connect_tcp">Zephyr Connect (TCP/AAC)</MenuItem>
        {props.profileKind === "rtp_mp2t" && (
          <MenuItem value="rtp_mp2t">Legacy RTP MPEG-TS</MenuItem>
        )}
      </TextField>
      {(props.profileKind === "hls" || props.profileKind === "icecast") && (
        <TextField
          label={props.profileKind === "hls" ? "HLS URI" : "Icecast stream URI"}
          helperText={props.profileKind === "hls"
            ? "ARC fetches this playlist URL; no separate UDP port is needed."
            : "ARC fetches an existing AAC, MP3 or Ogg/Opus stream URL; direct publishing to ARC is not yet supported."}
          disabled={props.disabled}
          value={props.sourceUri}
          onChange={(event) => props.onSourceUriChange(event.target.value)}
          required
        />
      )}
      {(props.profileKind === "rtp_l16" ||
        props.profileKind === "rtp_l24") && (
        <Typography variant="caption" color="text.secondary">
          48 kHz stereo linear PCM · dynamic RTP payload type
        </Typography>
      )}
      {(props.profileKind === "alsa_l16" || props.profileKind === "wasapi_l16") ? (
        <TextField
          label={props.profileKind === "alsa_l16" ? "ALSA device" : "WASAPI endpoint ID"}
          helperText={props.profileKind === "wasapi_l16" ? "WASAPI input routing is not yet supported." : undefined}
          disabled={props.disabled}
          value={props.sourceDevice}
          onChange={(event) => props.onSourceDeviceChange(event.target.value)}
          required
        />
      ) : props.profileKind !== "hls" && props.profileKind !== "icecast" ? (
        <>
          <TextField
            disabled={props.disabled}
            label={
              props.profileKind === "srt_mpeg_ts"
                ? (props.sourceMode === "listener" ? "Local listen address" : "Remote SRT host")
                : "Bind address"
            }
            helperText={props.profileKind === "srt_mpeg_ts"
              ? (props.sourceMode === "listener"
                ? "Use an address on the worker host, not the sender's address."
                : "Use the address of the remote SRT listener.")
              : undefined}
            value={
              props.profileKind === "srt_mpeg_ts"
                ? props.sourceHost
                : props.sourceBindAddress
            }
            onChange={(event) => {
              if (props.profileKind === "srt_mpeg_ts") {
                props.onSourceHostChange(event.target.value);
              } else {
                props.onSourceBindAddressChange(event.target.value);
              }
            }}
            required
          />
          <TextField
            label={props.profileKind === "srt_mpeg_ts" ? "SRT port" : props.profileKind === "zephyr_connect_tcp" ? "TCP port" : "UDP port"}
            disabled={props.disabled}
            type="number"
            value={props.sourcePort}
            onChange={(event) => props.onSourcePortChange(event.target.value)}
            inputProps={{ min: 1, max: 65535 }}
            required
          />
          {(props.profileKind === "rtp_l16" ||
            props.profileKind === "rtp_l24") && (
            <TextField
              label="RTP payload type"
              disabled={props.disabled}
              type="number"
              value={props.sourcePayloadType}
              onChange={(event) =>
                props.onSourcePayloadTypeChange(event.target.value)
              }
              inputProps={{ min: 96, max: 127 }}
              required
            />
          )}
          {props.profileKind === "zephyr_connect_tcp" && (
            <>
              <TextField label="Stable interface ID" disabled={props.disabled}
                value={props.sourceInterfaceId} onChange={(event) => props.onSourceInterfaceIdChange(event.target.value)} required />
              <TextField label="Allowed sender IP" disabled={props.disabled}
                value={props.sourceAllowedAddress} onChange={(event) => props.onSourceAllowedAddressChange(event.target.value)} required />
              <FormControlLabel label="Accept interleaved Zephyr control records (audio only)"
                control={<Switch disabled={props.disabled} checked={props.sourceTcpControlEnabled}
                  onChange={(event) => props.onSourceTcpControlEnabledChange(event.target.checked)} />} />
              {props.sourceTcpControlEnabled && (
                <>
                  <TextField select label="TCP control RTP payload type" disabled={props.disabled}
                    value={props.sourceGpioPayloadType}
                    onChange={(event) => props.onSourceGpioPayloadTypeChange(Number(event.target.value))}>
                    <MenuItem value={25}>25</MenuItem>
                    <MenuItem value={99}>99 (observed alternate sender)</MenuItem>
                  </TextField>
                  <TextField label="TCP control SSRC (decimal)" type="number" disabled={props.disabled}
                    value={props.sourceGpioSsrc} onChange={(event) => props.onSourceGpioSsrcChange(event.target.value)}
                    inputProps={{ min: 0, max: 4294967295, step: 1 }} required
                    helperText="Confirm the sender's control SSRC. Only matching 13-byte GPIO and 15-byte ancillary records are skipped; unknown framing is rejected." />
                </>
              )}
              <Typography variant="caption" color="text.secondary">
                TCP accepts 48 kHz stereo AAC-LC audio. Optional control filtering does not enable TCP GPIO monitoring or actions.
                IP filtering is not authentication.
              </Typography>
            </>
          )}
          {props.profileKind === "rtp_l24" && (
            <TextField label="Multicast interface (optional)" disabled={props.disabled}
              value={props.sourceMulticastInterface}
              onChange={(event) => props.onSourceMulticastInterfaceChange(event.target.value)}
              inputProps={{ maxLength: 255 }}
              helperText="Worker network interface used to join multicast, for example enp7s0. Blank preserves automatic interface selection." />
          )}
          {props.profileKind === "zephyr_connect_rtp" && (
            <>
              <TextField label="UDP audio buffer (ms)" type="number" disabled={props.disabled}
                value={props.sourceAudioBufferMs}
                onChange={(event) => props.onSourceAudioBufferMsChange(event.target.value)}
                inputProps={{ min: 0, max: 5000, step: 1 }}
                error={!validZephyrAudioBuffer(props.sourceAudioBufferMs)}
                helperText="0-5000 ms; default 500 ms. GPIO output is not yet audio-synchronized." required />
              <TextField
                label="Stable interface ID"
                disabled={props.disabled}
                value={props.sourceInterfaceId}
                onChange={(event) =>
                  props.onSourceInterfaceIdChange(event.target.value)
                }
                required
              />
              <TextField
                label="Allowed sender IP"
                disabled={props.disabled}
                value={props.sourceAllowedAddress}
                onChange={(event) =>
                  props.onSourceAllowedAddressChange(event.target.value)
                }
                required
              />
              <TextField select label="GPIO RTP payload type" disabled={props.disabled}
                value={props.sourceGpioPayloadType}
                onChange={(event) => props.onSourceGpioPayloadTypeChange(Number(event.target.value))}
                helperText="Use 25 for the reference profile. Select 99 only for a confirmed alternate sender; audio and GPIO must have different SSRCs.">
                <MenuItem value={25}>25 (reference profile)</MenuItem>
                <MenuItem value={99}>99 (alternate sender profile)</MenuItem>
              </TextField>
              <Button type="button" variant="outlined" onClick={props.onDiscover}
                disabled={props.disabled || !props.sourceBindAddress || !props.sourceAllowedAddress ||
                  !Number.isInteger(Number(props.sourcePort)) ||
                  Number(props.sourcePort) < 1 || Number(props.sourcePort) > 65535}>
                {props.discovering ? "Listening for Zephyr..." : "Discover Zephyr stream"}
              </Button>
              {props.discoveryError && <Alert severity="error">{props.discoveryError}</Alert>}
              {props.discovery && (
                <Alert severity="info">
                  Observed sender port {props.discovery.sourcePort}, audio SSRC {props.discovery.audioSsrc},
                  GPIO SSRC {props.discovery.gpioSsrc}. Confirm these belong to this channel.
                  <Button type="button" disabled={props.disabled} onClick={props.onConfirmDiscovery}>
                    Confirm observed stream
                  </Button>
                  {zephyrIdentityConfirmed(props.sourceAllowedPort, props.sourceAudioSsrc, props.sourceGpioSsrc) && (
                    <Button type="button" disabled={props.disabled} onClick={props.onDismissDiscovery}>
                      Keep current identity
                    </Button>
                  )}
                </Alert>
              )}
              <Accordion disableGutters>
                <AccordionSummary expandIcon={<span aria-hidden="true">&#9662;</span>}
                  disabled={props.disabled}>Advanced: enter identities manually</AccordionSummary>
                <AccordionDetails>
                  <Stack spacing={2}>
                    <TextField label="Allowed sender UDP port" type="number" disabled={props.disabled}
                      value={props.sourceAllowedPort}
                      onChange={(event) => props.onSourceAllowedPortChange(event.target.value)}
                      inputProps={{ min: 1, max: 65535 }} />
                    <TextField label="Audio RTP SSRC" type="number" disabled={props.disabled}
                      value={props.sourceAudioSsrc}
                      onChange={(event) => props.onSourceAudioSsrcChange(event.target.value)}
                      helperText="Decimal value" inputProps={{ min: 0, max: 4294967295 }} />
                    <TextField label="GPIO RTP SSRC" type="number" disabled={props.disabled}
                      value={props.sourceGpioSsrc}
                      onChange={(event) => props.onSourceGpioSsrcChange(event.target.value)}
                      helperText="Decimal value" inputProps={{ min: 0, max: 4294967295 }} />
                  </Stack>
                </AccordionDetails>
              </Accordion>
              {props.sourceAllowedPort && (
                <Alert severity="success">
                  Configured sender port {props.sourceAllowedPort}, audio SSRC {props.sourceAudioSsrc},
                  GPIO SSRC {props.sourceGpioSsrc}.
                  {props.sourceAutoRelearn
                    ? " Automatic relearning is enabled for this sender IP."
                    : " Manual identities remain fixed until rediscovered."}
                </Alert>
              )}
              <Typography variant="caption" color="text.secondary">
                Discovery listens for 10 seconds on the worker. Stop routes using this UDP port first.
                Confirmed discoveries can relearn changed identities from the same sender IP.
                IP filtering is not authentication.
              </Typography>
              <Typography variant="subtitle1">GPIO provider field validation</Typography>
              <Typography variant="caption" color="text.secondary">
                Optional expected decimal bytes at offsets 1–7. Leave unknown fields blank.
                Select a group offset only when its byte and expected value are known;
                unmatched packets are rejected without interrupting audio.
              </Typography>
              <TextField select label="GPIO group field offset" disabled={props.disabled}
                value={props.sourceGroupOffset}
                onChange={(event) => props.onSourceGroupOffsetChange(event.target.value)}
                error={!validGpioProviderFields(props.sourceProviderFields, props.sourceGroupOffset)}
                helperText="A selected group field must also have an expected value.">
                <MenuItem value="">Unknown / unchecked</MenuItem>
                {[1, 2, 3, 4, 5, 6, 7].map((offset) => (
                  <MenuItem key={offset} value={String(offset)}>Offset {offset}</MenuItem>
                ))}
              </TextField>
              <Stack direction="row" spacing={1} flexWrap="wrap" useFlexGap>
                {props.sourceProviderFields.map((value, index) => (
                  <TextField key={index} label={`Expected field ${index + 1}`} type="number"
                    disabled={props.disabled} value={value}
                    inputProps={{ min: 0, max: 255, step: 1 }}
                    error={value !== "" && !validGpioProviderFields([value, "", "", "", "", "", ""], "")}
                    onChange={(event) => {
                      const fields = [...props.sourceProviderFields];
                      fields[index] = event.target.value;
                      props.onSourceProviderFieldsChange(fields);
                    }} />
                ))}
              </Stack>
              <Typography variant="subtitle1">Software-only GPIO test outputs</Typography>
              <Alert severity="info">
                Map an input pin below to a software output, then save. Start an audio route
                or preview for this input and leave it running. In the Zephyr GPIO monitor below,
                wait for a valid baseline, toggle that pin at the sender, and compare the input
                and software-output states and action history. The initial baseline creates no
                action. These tests do not operate hardware or verify audio alignment.
              </Alert>
              <Typography variant="caption" color="text.secondary">
                Optional, per-source logical outputs only; no physical control or verified audio
                alignment. Configured
                debounce suppresses transitions that do not remain stable. Each output may be mapped once.
              </Typography>
              <TextField label="Software GPIO debounce (ms)" type="number" disabled={props.disabled}
                value={props.sourceDebounceMs}
                onChange={(event) => props.onSourceDebounceMsChange(event.target.value)}
                inputProps={{ min: 0, step: 1 }}
                error={!validSoftwareGpioDebounce(props.sourceDebounceMs)}
                helperText="A state must remain stable for this time; 0 executes immediately." />
              {props.sourceSoftwarePins.map((output, input) => (
                <TextField key={input} select label={`Input pin ${input + 1} software output`}
                  disabled={props.disabled}
                  value={output === null ? "" : String(output)}
                  onChange={(event) => {
                    const pins = [...props.sourceSoftwarePins];
                    pins[input] = event.target.value === "" ? null : Number(event.target.value);
                    props.onSourceSoftwarePinsChange(pins);
                  }}>
                  <MenuItem value="">Disabled</MenuItem>
                  {[0, 1, 2, 3, 4].map((pin) => (
                    <MenuItem key={pin} value={String(pin)}
                      disabled={pin !== output && props.sourceSoftwarePins.includes(pin)}>
                      Software output {pin + 1}
                    </MenuItem>
                  ))}
                </TextField>
              ))}
            </>
          )}
          {props.profileKind === "srt_mpeg_ts" && (
            <TextField
              select
              label="SRT mode"
              disabled={props.disabled}
              value={props.sourceMode}
              onChange={(event) =>
                props.onSourceModeChange(
                  event.target.value as "caller" | "listener",
                )
              }
            >
              <MenuItem value="caller">Caller</MenuItem>
              <MenuItem value="listener">Listener</MenuItem>
            </TextField>
          )}
        </>
      ) : null}
    </>
  );
}

export function DestinationFields(
  props: Extract<ResourceWorkspaceProps, { kind: "output" }> & { disabled: boolean },
) {
  return (
    <>
      <TextField
        select
        label="Output profile"
        disabled={props.disabled}
        value={props.profileKind}
        onChange={(event) =>
          props.onProfileKindChange(
            event.target.value as DestinationMediaProfile["kind"],
          )
        }
      >
        <MenuItem value="srt_mpeg_ts">SRT MPEG-TS</MenuItem>
        <MenuItem value="rtp_l16">RTP L16</MenuItem>
        <MenuItem value="rtp_l24">RTP L24</MenuItem>
        <MenuItem value="udp_mpeg_ts">UDP MPEG-TS</MenuItem>
        <MenuItem value="hls">HLS</MenuItem>
        <MenuItem value="icecast">Icecast</MenuItem>
        <MenuItem value="alsa_l16">ALSA</MenuItem>
        <MenuItem value="wasapi_l16">WASAPI</MenuItem>
      </TextField>
      {props.profileKind === "hls" && (
        <TextField
          label="HLS segment location"
          helperText="Use one %05d or %d placeholder, ending in .ts. The worker directory must exist and be writable. Playlist: segment path + .m3u8."
          disabled={props.disabled}
          value={props.destinationLocation}
          onChange={(event) => props.onDestinationLocationChange(event.target.value)}
          required
        />
      )}
      {props.profileKind === "icecast" && (
        <>
          <TextField label="Icecast host" disabled={props.disabled}
            value={props.destinationIcecastHost}
            onChange={(event) => props.onDestinationIcecastHostChange(event.target.value)} required />
          <TextField label="Mount" disabled={props.disabled}
            value={props.destinationIcecastMount}
            onChange={(event) => props.onDestinationIcecastMountChange(event.target.value)} required />
          <TextField label="Username" disabled={props.disabled}
            value={props.destinationIcecastUsername}
            onChange={(event) => props.onDestinationIcecastUsernameChange(event.target.value)} required />
          <TextField label="Password" type="password" disabled={props.disabled}
            value={props.destinationIcecastPassword}
            onChange={(event) => props.onDestinationIcecastPasswordChange(event.target.value)} required />
          <TextField select label="Codec" disabled={props.disabled}
            value={props.destinationIcecastCodec}
            helperText="MP3 and Ogg/Opus publishing are supported. AAC publishing is not yet available."
            onChange={(event) => props.onDestinationIcecastCodecChange(event.target.value as "aac" | "mp3" | "opus")}>
            <MenuItem value="aac" disabled>AAC (not yet supported)</MenuItem>
            <MenuItem value="mp3">MP3</MenuItem>
            <MenuItem value="opus">Ogg/Opus</MenuItem>
          </TextField>
        </>
      )}
      {props.profileKind === "rtp_l24" && (
        <Typography variant="caption" color="text.secondary">
          48 kHz stereo linear PCM · dynamic RTP payload type
        </Typography>
      )}
      {(props.profileKind === "rtp_l16" || props.profileKind === "rtp_l24") && (
        <TextField
          label="RTP packet time (microseconds)"
          helperText="Optional: 125–4000 in steps of 125; also enables clock-paced output. Leave blank for the existing default."
          disabled={props.disabled}
          type="number"
          value={props.destinationPacketTime}
          onChange={(event) => props.onDestinationPacketTimeChange(event.target.value)}
          inputProps={{ min: 125, max: 4000, step: 125 }}
        />
      )}
      {(props.profileKind === "alsa_l16" || props.profileKind === "wasapi_l16") ? (
        <TextField
          label={props.profileKind === "alsa_l16" ? "ALSA device" : "WASAPI endpoint ID"}
          helperText={props.profileKind === "wasapi_l16" ? "Use the Windows audio endpoint ID, not its display name." : undefined}
          disabled={props.disabled}
          value={props.destinationDevice}
          onChange={(event) => props.onDestinationDeviceChange(event.target.value)}
          required
        />
      ) : (
        <>
          <TextField
            label={props.profileKind === "srt_mpeg_ts"
              ? (props.destinationMode === "listener" ? "Local listen address" : "Remote SRT host")
              : "Address"}
            helperText={props.profileKind === "srt_mpeg_ts"
              ? (props.destinationMode === "listener"
                ? "Use an address on the worker host, not the receiver's address."
                : "Use the address of the remote SRT listener.")
              : undefined}
            disabled={props.disabled}
            value={props.destinationAddress}
            onChange={(event) =>
              props.onDestinationAddressChange(event.target.value)
            }
            required
          />
          <TextField
            label="Destination port"
            disabled={props.disabled}
            type="number"
            value={props.destinationPort}
            onChange={(event) => props.onDestinationPortChange(event.target.value)}
            inputProps={{ min: 1, max: 65535 }}
            required
          />
          {props.profileKind !== "srt_mpeg_ts" ? (
            <TextField
              label="RTP payload type"
              disabled={props.disabled}
              type="number"
              value={props.destinationPayloadType}
              onChange={(event) =>
                props.onDestinationPayloadTypeChange(event.target.value)
              }
              inputProps={{ min: 96, max: 127 }}
              required
            />
          ) : (
            <TextField
              select
              label="SRT mode"
              disabled={props.disabled}
              value={props.destinationMode}
              onChange={(event) =>
                props.onDestinationModeChange(
                  event.target.value as "caller" | "listener",
                )
              }
            >
              <MenuItem value="caller">Caller</MenuItem>
              <MenuItem value="listener">Listener</MenuItem>
            </TextField>
          )}
        </>
      )}
    </>
  );
}

export function AutomationNumberEditor({
  kind, record, apiBaseUrl = "", onSaved,
}: {
  kind: "input" | "output";
  record: SourceRecord | DestinationRecord;
  apiBaseUrl?: string;
  onSaved: () => Promise<void>;
}) {
  const [number, setNumber] = useState(record.automationNumber ?? "");
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState("");
  useEffect(() => { setNumber(record.automationNumber ?? ""); }, [record.automationNumber]);
  async function save(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    setError("");
    if (!/^[0-9]{1,100}$/.test(number)) {
      setError("Enter a routing number containing 1-100 digits.");
      return;
    }
    setSaving(true);
    try {
      const updated = await setAutomationNumber(kind, record.id, record.automationNumber, number, apiBaseUrl);
      setNumber(updated.automationNumber ?? "");
      await onSaved();
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : String(reason));
      if (reason instanceof ApiRequestError && reason.status === 409) await onSaved();
    } finally {
      setSaving(false);
    }
  }
  return (
    <Stack component="form" spacing={1} onSubmit={save} aria-label={`Routing number for ${record.friendlyName}`}>
      <TextField label="Routing number" value={number}
        onChange={(event) => setNumber(event.target.value)} required disabled={saving}
        inputProps={{ inputMode: "numeric", pattern: "[0-9]{1,100}", maxLength: 100 }}
        helperText="Stable automation ID, independent of display order. Changing it does not stop audio." />
      {error && <Alert severity="error">{error}</Alert>}
      <Button type="submit" variant="outlined" disabled={saving || number === record.automationNumber}>
        {saving ? "Saving routing number..." : "Save routing number"}
      </Button>
    </Stack>
  );
}

export function ResourceRow({
  record,
}: {
  record: SourceRecord | DestinationRecord;
}) {
  return (
    <Box
      sx={{
        py: 0.25,
        display: "flex",
        flex: 1,
        minWidth: 0,
        flexWrap: "wrap",
        alignItems: "center",
        gap: 1,
      }}
    >
        <Typography variant="body2" sx={{ fontWeight: 600, border: 1, borderColor: "divider", borderRadius: 1, px: 1, py: 0.5, overflowWrap: "anywhere" }}>
          {record.friendlyName} ({record.automationNumber == null
            ? "Unassigned" : record.automationNumber.replace(/^0+(?=\d)/, "").padStart(3, "0")})
        </Typography>
        <Typography variant="caption" color="text.secondary">
          {record.configuration.kind} · Revision {record.currentRevision}
        </Typography>
          <Chip
            size="small"
            label={
              record.lifecycle === "draft"
                ? "Draft - validation needed"
                : record.lifecycle === "validated" || record.lifecycle === "active"
                  ? "Active"
                  : `Configuration ${record.lifecycle}`
            }
            color={record.lifecycle === "validated" || record.lifecycle === "active" ? "success" : "default"}
            variant="outlined"
          />
    </Box>
  );
}

function AdminWorkspace({
  themeMode,
  onThemeChange,
  healthLabel,
  healthy,
  error,
  onPasswordChanged,
}: {
  themeMode: "dark" | "light";
  onThemeChange: (mode: "dark" | "light") => void;
  healthLabel: string;
  healthy: boolean;
  error: string;
  onPasswordChanged: () => void;
}) {
  const [currentPassword, setCurrentPassword] = useState("");
  const [newPassword, setNewPassword] = useState("");
  const [confirmPassword, setConfirmPassword] = useState("");
  const [passwordError, setPasswordError] = useState("");
  const [changingPassword, setChangingPassword] = useState(false);

  async function changePassword(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    setPasswordError("");
    if (newPassword !== confirmPassword) {
      setPasswordError("The password entries do not match.");
      return;
    }
    setChangingPassword(true);
    try {
      await changeAdminPassword(currentPassword, newPassword, apiBaseUrl);
      onPasswordChanged();
    } catch (requestError) {
      setPasswordError(
        requestError instanceof ApiRequestError && requestError.status === 401
          ? "The current password was rejected."
          : "The password could not be changed. Check the values and try again.",
      );
    } finally {
      setChangingPassword(false);
    }
  }

  return (
    <Box
      sx={{
        display: "grid",
        gridTemplateColumns: { xs: "1fr", md: "minmax(280px, 1fr) 1fr" },
        gap: 2.5,
      }}
    >
      <Card>
        <CardContent>
          <Stack spacing={2}>
            <Typography variant="h6" component="h2">
              Appearance
            </Typography>
            <Typography variant="body2" color="text.secondary">
              Choose the workstation color theme.
            </Typography>
            <FormControlLabel
              control={
                <Switch
                  checked={themeMode === "dark"}
                  onChange={(event) =>
                    onThemeChange(event.target.checked ? "dark" : "light")
                  }
                  inputProps={{ "aria-label": "Use dark theme" }}
                />
              }
              label={`${themeMode === "dark" ? "Dark" : "Light"} theme`}
            />
          </Stack>
        </CardContent>
      </Card>
      <Card>
        <CardContent>
          <Stack spacing={2}>
            <Typography variant="h6" component="h2">
              Service status
            </Typography>
            <Chip
              label={healthLabel}
              color={healthy ? "success" : error ? "error" : "default"}
              variant="outlined"
              sx={{ alignSelf: "flex-start" }}
            />
            {error && <Alert severity="error">{error}</Alert>}
            <Typography variant="body2" color="text.secondary">
              Local administrator authentication is enabled. Worker credentials
              are independently provisioned through deployment secrets.
            </Typography>
            <Typography variant="body2" color="text.secondary">
              Route activation requires a connected worker with matching media
              capabilities. Review operation results in the crosspoint grid.
            </Typography>
          </Stack>
        </CardContent>
      </Card>
      <Card>
        <CardContent>
          <Stack component="form" spacing={2} onSubmit={changePassword}>
            <Typography variant="h6" component="h2">
              Administrator password
            </Typography>
            <Typography variant="body2" color="text.secondary">
              Changing the password revokes all active administrator sessions.
              Sign in again after the update.
            </Typography>
            {passwordError && <Alert severity="error">{passwordError}</Alert>}
            <TextField
              label="Current password"
              type="password"
              value={currentPassword}
              onChange={(event) => setCurrentPassword(event.target.value)}
              autoComplete="current-password"
              required
            />
            <TextField
              label="New password"
              type="password"
              value={newPassword}
              onChange={(event) => setNewPassword(event.target.value)}
              autoComplete="new-password"
              inputProps={{ minLength: 12, maxLength: 128 }}
              required
            />
            <TextField
              label="Confirm new password"
              type="password"
              value={confirmPassword}
              onChange={(event) => setConfirmPassword(event.target.value)}
              autoComplete="new-password"
              inputProps={{ minLength: 12, maxLength: 128 }}
              required
            />
            <Button type="submit" variant="contained" disabled={changingPassword}>
              {changingPassword ? "Changing..." : "Change password"}
            </Button>
          </Stack>
        </CardContent>
      </Card>
    </Box>
  );
}
