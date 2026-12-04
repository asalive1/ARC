ARC Experimental Windows Worker - isolated acceptance candidate only

This is the ARC worker, not the standalone audio diagnostic. It is not an
approved production release. Do not redistribute it. Read the included
THIRD-PARTY-NOTICES.txt; exact release provenance and source obligations remain
under review. The selected runtime supports RTP L16/L24 input and WASAPI
output. It does not bundle the HLS, Icecast, SRT or general decoder plugins.
Unsupported adapters must not be advertised or scheduled to this worker.

Installation
------------
Run Install.cmd from a prepared package, not from the source scripts folder.
It copies payload to %LOCALAPPDATA%\ARC-Worker-Experimental and refuses to
overwrite an existing installation. It does not start the worker, install a
service, change PowerShell execution policy, open the firewall, or modify ARC.
If installation fails, inspect the explicitly named partial destination.
Keep the installed audio diagnostic separate and do not overwrite it.

This protocol-3 worker requires a matching protocol-3 controller. Older
protocol-2 controllers are incompatible. The test server has been upgraded;
other installations still require an explicitly approved coordinated rollout.
The installer contains no
credentials, enrollment authorization, endpoint, or live worker identity.

Secure configuration
--------------------
An administrator must provision a unique worker ID, trusted WSS endpoint,
matching worker token, and secure PostgreSQL connection. Keep credentials in
separate files readable only by the intended Windows account and administrators;
do not put them in the package, chat, command-line arguments, or Git.
Use PostgreSQL sslmode=verify-full with its trusted certificate as appropriate.
Do not bypass certificate validation or expose PostgreSQL broadly.

In an interactive PowerShell window, configure the following process-local
environment variables using approved values and protected files:

$env:DATABASE_URL = [IO.File]::ReadAllText('C:\protected\database-url.txt').Trim()
$env:ARC_WORKER_ID = 'REPLACE_WITH_UNIQUE_WORKER_UUID'
$env:ARC_WORKER_NAME = 'arc-windows-acceptance'
$env:ARC_WORKER_CONTROL_ENDPOINT = 'wss://REPLACE_WITH_TRUSTED_HOST/api/v1/workers/control'
$env:ARC_WORKER_CONTROL_CA_FILE = 'C:\protected\worker-ca.pem'
$env:ARC_WORKER_CONTROL_TOKEN_FILE = 'C:\protected\worker-token.txt'

For bounded replacement acceptance, configure sufficient staging headroom;
the isolated two-route RTP test used ARC_WORKER_CAPACITY_UNITS=4. This is a
test admission limit, not measured hardware capacity. The default is 2.

The token file must contain the matching 64-character hexadecimal token.
Use the CA file only for the approved private trust chain; never install it
globally as part of this test. The launcher uses private DLL/plugin paths and
preserves normal Windows certificate validation. It requires output fencing.

Enrollment and running
----------------------
Before first enrollment, independently confirm every unfenced publisher that
could use the test destinations is stopped, including standalone diagnostics
and external senders. Obtain operator authorization, then set:

$env:ARC_WORKER_OUTPUT_FENCE_INITIAL_ENROLLMENT = 'true'
& "$env:LOCALAPPDATA\ARC-Worker-Experimental\Run-Worker.cmd"

After enrollment, remove the initial-enrollment variable from the launching
shell and do not reuse that authorization. Use only approved test routes and
outputs. Claims never expire into takeover. If restart is blocked by a held
claim, do not delete claims or change incarnation to force audio ownership.
Windows independent process-evidence recovery is not implemented. Stop must
confirm local shutdown AND durable claim release; retain any reported failure
for investigation. Ctrl+C requests a worker shutdown, not proof of claim release.

Acceptance
----------
Keep the standalone diagnostic stopped before controller-driven audio tests.
Use stereo 48 kHz RTP L16 or L24 with the correct port/payload type; for
multicast on this PC select audio NIC 192.168.87.30, not its other interface.
Use the full WASAPI endpoint ID already verified with the diagnostic.
Verify audible continuity, route Start/Stop, explicit replacement, reconnect,
and approved endpoint disruption/recovery. Running alone proves neither packet
arrival nor audible output. HLS/Icecast/SRT acceptance requires a separately
reviewed worker runtime with those adapters and approved test endpoints.

Close the worker and confirm quiescence before uninstalling this exact installed
folder. Uninstalling files does not release database claims.
