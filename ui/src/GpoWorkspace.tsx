import { useState, type FormEvent } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  Alert,
  Box,
  Button,
  Chip,
  Dialog,
  DialogActions,
  DialogContent,
  DialogTitle,
  FormControlLabel,
  MenuItem,
  Paper,
  Stack,
  Switch,
  TextField,
  Typography,
} from "@mui/material";

import {
  deleteGpoOutput,
  fetchGpoOutputs,
  fetchSignalEvents,
  saveGpoOutput,
  setGpoOutputState,
  type GpoLineEnding,
  type GpoOutputInput,
  type GpoOutputRecord,
  type SignalEventRecord,
} from "./api";

export interface GpoForm {
  friendlyName: string;
  automationNumber: string;
  enabled: boolean;
  pulseDurationMs: string;
  transport: "tcp_message" | "udp_message";
  address: string;
  port: string;
  highMessage: string;
  lowMessage: string;
  pulseMessage: string;
  lineEnding: GpoLineEnding;
}

export const emptyGpoForm: GpoForm = {
  friendlyName: "", automationNumber: "", enabled: true, pulseDurationMs: "500",
  transport: "tcp_message", address: "", port: "", highMessage: "", lowMessage: "",
  pulseMessage: "", lineEnding: "none",
};

export function formatGpoNumber(number: string): string {
  return number.replace(/^0+(?=\d)/, "").padStart(3, "0");
}

export function gpoFormFromRecord(record: GpoOutputRecord): GpoForm {
  return {
    friendlyName: record.friendlyName,
    automationNumber: record.automationNumber,
    enabled: record.enabled,
    pulseDurationMs: String(record.pulseDurationMs),
    transport: record.driver.kind,
    address: record.driver.address,
    port: String(record.driver.port),
    highMessage: record.driver.highMessage,
    lowMessage: record.driver.lowMessage,
    pulseMessage: record.driver.pulseMessage ?? "",
    lineEnding: record.driver.lineEnding,
  };
}

/** Returns the request body, or a message describing the first invalid field. */
export function gpoFormToInput(form: GpoForm): GpoOutputInput | string {
  const name = form.friendlyName.trim();
  if (!name || name.length > 100 || name.includes("'")) return "Enter a name of 1-100 characters without single quotes.";
  const number = form.automationNumber.trim();
  if (number && !/^\d{1,9}$/.test(number.replace(/^0+(?=\d)/, "")) || /^0+$/.test(number)) {
    return "GPO number must be 1-999999999, or blank to assign the next number.";
  }
  const pulse = Number(form.pulseDurationMs);
  if (!Number.isInteger(pulse) || pulse < 10 || pulse > 60000) return "Pulse duration must be 10-60000 ms.";
  const port = Number(form.port);
  if (!Number.isInteger(port) || port < 1 || port > 65535) return "Port must be 1-65535.";
  if (!form.address.trim()) return "Enter the device IP address.";
  if (!form.highMessage || !form.lowMessage) return "Enter both the high and low messages.";
  return {
    friendlyName: name,
    ...(number ? { automationNumber: number } : {}),
    enabled: form.enabled,
    pulseDurationMs: pulse,
    driver: {
      kind: form.transport,
      address: form.address.trim(),
      port,
      highMessage: form.highMessage,
      lowMessage: form.lowMessage,
      ...(form.pulseMessage ? { pulseMessage: form.pulseMessage } : {}),
      lineEnding: form.lineEnding,
    },
  };
}

const stateColors: Record<GpoOutputRecord["state"], "default" | "success" | "warning"> = {
  unknown: "default", low: "default", high: "success", pulsing: "warning",
};

export function SignalEventList({ events }: { events: SignalEventRecord[] }) {
  if (events.length === 0) return <Typography color="text.secondary">No signal events yet.</Typography>;
  return (
    <Box component="table" sx={{ width: "100%", borderCollapse: "collapse", "& td, & th": { textAlign: "left", py: 0.5, pr: 2, borderBottom: 1, borderColor: "divider", fontSize: 14 } }}>
      <thead>
        <tr><th>Time</th><th>Origin</th><th>GPO</th><th>Action</th><th>Outcome</th><th>Code</th></tr>
      </thead>
      <tbody>
        {events.map((event) => (
          <tr key={event.id}>
            <td>{new Date(event.occurredAt).toLocaleTimeString()}</td>
            <td>{event.origin}</td>
            <td>{event.gpoOutputName ?? "-"}</td>
            <td>{event.action ?? "-"}</td>
            <td><Chip size="small" label={event.outcome} color={event.outcome === "failed" || event.outcome === "rejected" ? "error" : event.outcome === "dispatched" ? "success" : "default"} /></td>
            <td>{event.code}</td>
          </tr>
        ))}
      </tbody>
    </Box>
  );
}

export function GpoWorkspace({ apiBaseUrl }: { apiBaseUrl: string }) {
  const queryClient = useQueryClient();
  const outputs = useQuery({ queryKey: ["gpo-outputs"], queryFn: () => fetchGpoOutputs(apiBaseUrl), refetchInterval: 2000 });
  const events = useQuery({ queryKey: ["signal-events"], queryFn: () => fetchSignalEvents(apiBaseUrl), refetchInterval: 2000 });
  const [editing, setEditing] = useState<GpoOutputRecord | "new" | null>(null);
  const [form, setForm] = useState<GpoForm>(emptyGpoForm);
  const [formError, setFormError] = useState("");
  const [actionError, setActionError] = useState("");
  const refresh = () => {
    void queryClient.invalidateQueries({ queryKey: ["gpo-outputs"] });
    void queryClient.invalidateQueries({ queryKey: ["signal-events"] });
  };
  const save = useMutation({
    mutationFn: (input: GpoOutputInput) => saveGpoOutput(input, editing && editing !== "new" ? editing : undefined, apiBaseUrl),
    onSuccess: () => { setEditing(null); refresh(); },
    onError: (error) => setFormError(error.message),
  });
  const command = useMutation({
    mutationFn: ({ id, state }: { id: string; state: "high" | "low" | "pulse" }) => setGpoOutputState(id, state, apiBaseUrl),
    onSuccess: () => { setActionError(""); refresh(); },
    onError: (error) => { setActionError(error.message); refresh(); },
  });
  const remove = useMutation({
    mutationFn: (record: GpoOutputRecord) => deleteGpoOutput(record.id, record.revision, apiBaseUrl),
    onSuccess: () => { setActionError(""); refresh(); },
    onError: (error) => setActionError(error.message),
  });
  const open = (record: GpoOutputRecord | "new") => {
    setForm(record === "new" ? emptyGpoForm : gpoFormFromRecord(record));
    setFormError("");
    setEditing(record);
  };
  const submit = (event: FormEvent) => {
    event.preventDefault();
    const input = gpoFormToInput(form);
    if (typeof input === "string") setFormError(input);
    else save.mutate(input);
  };
  const field = (key: keyof GpoForm) => ({
    value: form[key] as string,
    onChange: (event: { target: { value: string } }) => setForm({ ...form, [key]: event.target.value }),
  });

  return (
    <Stack spacing={3}>
      <Paper variant="outlined" sx={{ p: 2 }}>
        <Stack direction="row" justifyContent="space-between" alignItems="center" sx={{ mb: 1 }}>
          <Typography variant="h6">GPO outputs</Typography>
          <Button variant="contained" onClick={() => open("new")}>Add GPO output</Button>
        </Stack>
        <Typography variant="body2" color="text.secondary" sx={{ mb: 2 }}>
          Automation sends <code>API:&lt;key&gt; GPO:&lt;number or 'name'&gt; STATE:H|L|P</code>. The key needs the gpo.write scope.
        </Typography>
        {outputs.error && <Alert severity="error">GPO outputs unavailable: {outputs.error.message}</Alert>}
        {actionError && <Alert severity="error" onClose={() => setActionError("")}>{actionError}</Alert>}
        {outputs.data?.length === 0 && <Typography color="text.secondary">No GPO outputs configured.</Typography>}
        <Stack spacing={1}>
          {outputs.data?.map((record) => (
            <Paper key={record.id} variant="outlined" sx={{ p: 1.5 }}>
              <Stack direction={{ xs: "column", md: "row" }} spacing={1} alignItems={{ md: "center" }} justifyContent="space-between">
                <Box>
                  <Typography sx={{ fontWeight: 600 }}>{record.friendlyName} ({formatGpoNumber(record.automationNumber)})</Typography>
                  <Typography variant="body2" color="text.secondary">
                    {record.driver.kind === "tcp_message" ? "TCP" : "UDP"} {record.driver.address}:{record.driver.port} · pulse {record.pulseDurationMs} ms{record.enabled ? "" : " · disabled"}
                  </Typography>
                </Box>
                <Stack direction="row" spacing={1} alignItems="center" flexWrap="wrap">
                  <Chip label={record.state} color={stateColors[record.state]} />
                  {(["high", "low", "pulse"] as const).map((state) => (
                    <Button key={state} size="small" variant="outlined" disabled={!record.enabled || command.isPending}
                      onClick={() => command.mutate({ id: record.id, state })}>
                      {state === "high" ? "High" : state === "low" ? "Low" : "Pulse"}
                    </Button>
                  ))}
                  <Button size="small" onClick={() => open(record)}>Edit</Button>
                  <Button size="small" color="error" disabled={remove.isPending}
                    onClick={() => { if (window.confirm(`Delete ${record.friendlyName}?`)) remove.mutate(record); }}>Delete</Button>
                </Stack>
              </Stack>
            </Paper>
          ))}
        </Stack>
      </Paper>

      <Paper variant="outlined" sx={{ p: 2 }}>
        <Typography variant="h6" sx={{ mb: 1 }}>Signal event monitor</Typography>
        {events.error && <Alert severity="error">Signal events unavailable: {events.error.message}</Alert>}
        {events.data && <SignalEventList events={events.data} />}
      </Paper>

      <Dialog open={editing !== null} onClose={() => setEditing(null)} maxWidth="sm" fullWidth>
        <Box component="form" onSubmit={submit}>
          <DialogTitle>{editing === "new" ? "Add GPO output" : "Edit GPO output"}</DialogTitle>
          <DialogContent>
            <Stack spacing={2} sx={{ mt: 1 }}>
              {formError && <Alert severity="error">{formError}</Alert>}
              <TextField label="Name" required {...field("friendlyName")} />
              <TextField label="GPO number" {...field("automationNumber")} helperText="Blank assigns the next number. Used as GPO:001." />
              <FormControlLabel control={<Switch checked={form.enabled} onChange={(event) => setForm({ ...form, enabled: event.target.checked })} />} label="Enabled" />
              <TextField label="Pulse duration (ms)" required {...field("pulseDurationMs")} />
              <TextField select label="Transport" {...field("transport")}>
                <MenuItem value="tcp_message">TCP message (one connection per message)</MenuItem>
                <MenuItem value="udp_message">UDP message</MenuItem>
              </TextField>
              <Stack direction="row" spacing={2}>
                <TextField label="Device IP address" required fullWidth {...field("address")} />
                <TextField label="Port" required {...field("port")} />
              </Stack>
              <TextField label="High message" required {...field("highMessage")} />
              <TextField label="Low message" required {...field("lowMessage")} />
              <TextField label="Pulse message" {...field("pulseMessage")} helperText="Optional. When blank, a pulse sends High, then Low after the pulse duration." />
              <TextField select label="Line ending" {...field("lineEnding")}>
                <MenuItem value="none">None</MenuItem>
                <MenuItem value="cr">CR</MenuItem>
                <MenuItem value="lf">LF</MenuItem>
                <MenuItem value="crlf">CR LF</MenuItem>
              </TextField>
            </Stack>
          </DialogContent>
          <DialogActions>
            <Button onClick={() => setEditing(null)}>Cancel</Button>
            <Button type="submit" variant="contained" disabled={save.isPending}>Save</Button>
          </DialogActions>
        </Box>
      </Dialog>
    </Stack>
  );
}