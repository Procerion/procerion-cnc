# CNC simulation over TCP

The CNC engine (`procerion-cnc-engine`, package `org.procerion.cnc`) serves the job port described here.
On a PLC the runtime starts it as a service of the extension: add **CNC** under the PLC's extensions in
Studio, choose the program's variables for Enable, Feed hold, the override and the status, and upload. The
panel then connects to the engine's job port on the PLC through an SSH tunnel (below). Without a PLC,
`procerion-cnc-engine --simulate --listen 127.0.0.1:8765` (or the panel's own simulation) runs the same
engine with Enable always on.

The separate CNC simulator accepts versioned jobs exported from the CNC tool (package `org.procerion.cnc`, opened from **Tools** in Studio's project tree) via **Export simulation job…**. The simulator and the panel are `procerion-cnc-panel` in the same package (built with `scripts/build-cnc-tools.ps1`). It validates the job before staging it. **Run simulation** starts the selected revision. The panel reads the active source line, position and run state from the runtime.

## Same computer

Start the simulator from PowerShell:

~~~powershell
& .\packages\org.procerion.cnc\bin\procerion-cnc-panel.exe --cnc-sim-listen 127.0.0.1:8765
~~~

In the panel, select **Simulation connection**, enter `127.0.0.1:8765`, then select **Open simulation job…**. You can also launch the panel with a job path followed by `--cnc-runtime 127.0.0.1:8765`.

## Separate runtime computer

Start the simulator on the runtime computer with the same loopback address. From the panel computer, open an SSH tunnel to the runtime host:

~~~sh
ssh -N -o ExitOnForwardFailure=yes -L 127.0.0.1:8765:127.0.0.1:8765 user@runtime-host
~~~

Leave the tunnel open and select `127.0.0.1:8765` in the panel. SSH authenticates the remote host and user. The simulator TCP port is bound to loopback and is intended for trusted local clients or authenticated SSH forwarding. The simulator serves one panel connection at a time.

Closing the panel leaves the job in the simulator process. Reopen the same job to resume observing its revision. A different revision can be staged after the running job completes or is reset. A simulator restart clears the staged job. This endpoint provides simulated motion only.

## The pendant

`procerion-cnc-panel` finds an XHC HB04 pendant (wired USB, 10CE:EB70) by itself and finds it again when it
is plugged in; `--no-pendant` leaves it alone. With the pendant the panel connects to the engine even without
a job, so the axes can be jogged.

| On the pendant | What it does |
|---|---|
| MPG mode | The wheel jogs (off when the pendant is plugged in; off again stops a jog) |
| Selector X, Y, Z + wheel | Jogs the axis by the step per detent |
| STEP++ | Steps 0.001 / 0.01 / 0.1 / 1 mm |
| Selector Feed + wheel | The panel's feed override, 5 % per detent (multiplied with the program's) |
| Start/Pause | Starts a staged or complete job, pauses a running one, resumes a paused one |
| Stop | Pauses the job and stops a jog |
| RESET, Rewind | Resets the job when it has stopped |

The other keys (spindle, macros, =0, =1/2, Safe-Z, Probe-Z, Home, Goto zero) are not used yet. The display shows
the position (work and machine coordinates are the same until work offsets come), the feed and the override.

The engine takes a jog only when no job runs, with Enable from the program and contact with the PLC; the axis
follows its target with its acceleration and jog speed (set per axis in the engine's setup, with optional soft
limits), never more than half a second of travel ahead, and brakes at once when Enable goes. The pendant is an
operator's convenience, never a safety device.

On Linux the user running the panel needs read and write access to the pendant's `/dev/hidraw*`, for example
with a udev rule:

~~~text
SUBSYSTEM=="hidraw", ATTRS{idVendor}=="10ce", ATTRS{idProduct}=="eb70", MODE="0660", GROUP="plugdev"
~~~
