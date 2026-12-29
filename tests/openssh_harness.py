"""Shared OpenSSH test fixtures, process timing, and throughput helpers."""

import json
import os
import pathlib
import shlex
import shutil
import signal
import socket
import subprocess
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack, contextmanager


def available_port():
    with socket.socket() as stream:
        stream.bind(("127.0.0.1", 0))
        return stream.getsockname()[1]


def listen_loopback(listener, port):
    listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    try:
        listener.bind(("127.0.0.1", port))
    except OSError:
        return False
    listener.listen()
    return True


def port_released(port):
    with socket.socket() as released:
        return listen_loopback(released, port)


def sshd_executable():
    return shutil.which("sshd") or "/usr/sbin/sshd"


def generate_ed25519_pair(path, runner=subprocess.run):
    runner(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", path], check=True)


def write_sshd_config(
    config_path,
    *,
    port,
    host_key,
    authorized_keys,
    pid_file,
    account,
    extra_options=(),
):
    lines = [
        f"Port {port}",
        "ListenAddress 127.0.0.1",
        f"HostKey {host_key}",
        f"AuthorizedKeysFile {authorized_keys}",
        f"PidFile {pid_file}",
        "StrictModes no",
        "PubkeyAuthentication yes",
        "PasswordAuthentication no",
        "KbdInteractiveAuthentication no",
        "UsePAM no",
        "AllowTcpForwarding yes",
        "GatewayPorts no",
        *extra_options,
        f"AllowUsers {account}",
        "",
    ]
    config_path.write_text("\n".join(lines))


def wait_for_sshd(process, port, log_path, deadline=10):
    def ready():
        if process.poll() is not None:
            raise RuntimeError(log_path.read_text())
        try:
            with socket.create_connection(("127.0.0.1", port), timeout=0.1):
                return True
        except OSError:
            return False

    wait_until(ready, f"sshd on port {port}", deadline=deadline)


def stop_processes(processes):
    for process in processes:
        if process.poll() is None:
            process.terminate()
            try:
                process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()
        else:
            process.wait()


class CommandRecorder:
    """Time each command and separate service readiness/shutdown from its lifetime."""

    def __init__(self, evidence):
        self.next_id = 0
        self.evidence = evidence
        if evidence:
            evidence.mkdir(parents=True, exist_ok=True)
            (evidence / "command-times.jsonl").write_text("")
            (evidence / "commands").mkdir(exist_ok=True)

    def command(self, arguments):
        self.next_id += 1
        return {
            "command_id": self.next_id,
            "command": shlex.join(map(str, arguments)),
            "started_at": time.strftime("%Y-%m-%dT%H:%M:%S%z"),
        }

    def record(self, command, event, started, **details):
        record = {
            **command,
            "event": event,
            "elapsed_ms": (time.monotonic() - started) * 1000,
            **details,
        }
        line = json.dumps(record, ensure_ascii=False)
        print(f"TIMING {line}", flush=True)
        if self.evidence:
            with (self.evidence / "command-times.jsonl").open("a") as output:
                output.write(line + "\n")

    def save_output(self, command, result):
        if not self.evidence:
            return
        for stream in ("stdout", "stderr"):
            output = getattr(result, stream, None)
            if output is not None:
                if isinstance(output, str):
                    output = output.encode()
                path = self.evidence / "commands" / f"{command['command_id']:04d}.{stream}"
                path.write_bytes(output)

    def run(self, arguments, **options):
        command = self.command(arguments)
        started = time.monotonic()
        try:
            result = subprocess.run(arguments, **options)
        except (subprocess.CalledProcessError, subprocess.TimeoutExpired) as error:
            self.record(
                command,
                "command",
                started,
                exit_code=getattr(error, "returncode", None),
                error=type(error).__name__,
            )
            self.save_output(command, error)
            raise
        except OSError as error:
            self.record(command, "command", started, exit_code=None, error=str(error))
            raise
        self.record(command, "command", started, exit_code=result.returncode)
        self.save_output(command, result)
        return result

    def popen(self, arguments, **options):
        return TimedProcess(self, arguments, **options)


class TimedProcess(subprocess.Popen):
    def __init__(self, recorder, arguments, **options):
        self.recorder = recorder
        self.command = recorder.command(arguments)
        self.started = time.monotonic()
        self.stopping = None
        self.exit_recorded = False
        try:
            super().__init__(arguments, **options)
        except OSError as error:
            recorder.record(
                self.command, "spawn", self.started, exit_code=None, error=str(error)
            )
            raise
        recorder.record(self.command, "spawn", self.started, pid=self.pid)

    def mark_phase(self, phase):
        self.recorder.record(self.command, phase, self.started, pid=self.pid)

    def begin_stop(self, reason):
        if self.stopping is None:
            self.stopping = time.monotonic()
            self.stop_reason = reason

    def send_signal(self, sig):
        self.begin_stop(f"signal {signal.Signals(sig).name}")
        return super().send_signal(sig)

    def wait(self, timeout=None):
        result = super().wait(timeout=timeout)
        if not self.exit_recorded:
            self.exit_recorded = True
            # Lifetime includes deliberately keeping tunnels open; it is not command latency.
            self.recorder.record(
                self.command, "lifetime", self.started, pid=self.pid, exit_code=result
            )
            if self.stopping is not None:
                self.recorder.record(
                    self.command,
                    "shutdown",
                    self.stopping,
                    pid=self.pid,
                    exit_code=result,
                    reason=self.stop_reason,
                )
        return result


@contextmanager
def forwarded_pairs(listener, ports):
    """Pair each local client with its actual target, regardless of dial order."""
    with ExitStack() as sockets:
        clients = []
        for index, port in enumerate(ports):
            client = sockets.enter_context(
                socket.create_connection(("127.0.0.1", port), timeout=10)
            )
            clients.append(client)
            client.sendall(bytes([index]))
        targets = {}
        for _ in clients:
            target = sockets.enter_context(listener.accept()[0])
            target.settimeout(10)
            marker = target.recv(1)
            assert marker and marker[0] not in targets, "lost or duplicated TCP stream"
            targets[marker[0]] = target
            target.sendall(marker)
        for index, client in enumerate(clients):
            assert client.recv(1) == bytes([index]), "crossed TCP streams"
        yield clients, [targets[i] for i in range(len(clients))]


def relay_bridges(relay_port):
    # Count only established sockets accepted at the agent's fixed loopback port.
    local = f"0100007F:{relay_port:04X}"
    with open("/proc/net/tcp") as table:
        return sum(row[1] == local and row[3] == "01" for row in map(str.split, table))


def process_tree(pid):
    yield pid
    children = pathlib.Path(f"/proc/{pid}/task/{pid}/children").read_text()
    for child in children.split():
        yield from process_tree(int(child))


def cpu_seconds(pid):
    fields = pathlib.Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()
    return (int(fields[11]) + int(fields[12])) / os.sysconf("SC_CLK_TCK")


def peak_rss_kib(pid):
    for line in pathlib.Path(f"/proc/{pid}/status").read_text().splitlines():
        if line.startswith("VmHWM:"):
            return int(line.split()[1])
    raise RuntimeError(f"Missing peak RSS for {pid}")


def benchmark(listener, access_port, publisher, accessor, server):
    latencies = []
    for sample in range(120):
        started = time.monotonic()
        with forwarded_pairs(listener, [access_port]):
            if sample >= 20:
                latencies.append((time.monotonic() - started) * 1000)
    latencies.sort()
    metrics = {"first_byte_p50_ms": latencies[49], "first_byte_p95_ms": latencies[94]}

    processes = {
        "publish": [publisher.pid],
        "connect": [accessor.pid],
        "relay": list(process_tree(server.pid)),
    }
    streams = 8
    payload = os.urandom(4 * 1024 * 1024)
    metrics.update(streams=streams, bytes_per_stream=len(payload))

    def receive(stream):
        data = bytearray(len(payload))
        remaining = memoryview(data)
        while remaining:
            count = stream.recv_into(remaining)
            assert count, "unexpected EOF during throughput test"
            remaining = remaining[count:]
        assert data == payload, "forwarded data mismatch"

    with (
        forwarded_pairs(listener, [access_port] * streams) as (clients, targets),
        ThreadPoolExecutor(max_workers=2 * streams) as pool,
    ):
        initial = {name: sum(map(cpu_seconds, pids)) for name, pids in processes.items()}
        for direction, sources, sinks in [("upload", clients, targets), ("download", targets, clients)]:
            started = time.monotonic()
            workers = [pool.submit(receive, stream) for stream in sinks]
            workers.extend(pool.submit(stream.sendall, payload) for stream in sources)
            for worker in workers:
                worker.result()
            elapsed = time.monotonic() - started
            metrics[f"{direction}_mbps"] = streams * len(payload) * 8 / 1e6 / elapsed
        for name, pids in processes.items():
            metrics[f"{name}_cpu_seconds"] = sum(map(cpu_seconds, pids)) - initial[name]
            metrics[f"{name}_sum_peak_rss_kib"] = sum(map(peak_rss_kib, pids))
    return metrics


def wait_until(predicate, description, deadline=12):
    until = time.monotonic() + deadline
    while time.monotonic() < until:
        if predicate():
            return
        time.sleep(0.005)
    raise RuntimeError(f"Timed out waiting for {description}")


class TcpGate:
    """Interrupt selected client transports while keeping direct account control available."""

    def __init__(self, destination_port):
        self.destination_port = destination_port
        self.listener = socket.socket()
        self.listener.bind(("127.0.0.1", 0))
        self.listener.listen()
        self.listener.settimeout(0.2)
        self.port = self.listener.getsockname()[1]
        self.lock = threading.Lock()
        self.online = True
        self.connections = set()
        self.stopped = threading.Event()

    def __enter__(self):
        threading.Thread(target=self.accept, daemon=True).start()
        return self

    def __exit__(self, *exception):
        self.stopped.set()
        self.set_online(False)
        self.listener.close()

    def set_online(self, online):
        with self.lock:
            self.online = online
            if not online:
                for connection in self.connections:
                    for stream in connection:
                        try:
                            stream.shutdown(socket.SHUT_RDWR)
                        except OSError:
                            pass

    def accept(self):
        while not self.stopped.is_set():
            try:
                incoming, _ = self.listener.accept()
            except socket.timeout:
                continue
            except OSError:
                return
            threading.Thread(target=self.connection, args=(incoming,), daemon=True).start()

    def connection(self, incoming):
        outgoing = None
        pair = None
        try:
            with self.lock:
                if not self.online:
                    return
            outgoing = socket.create_connection(("127.0.0.1", self.destination_port), timeout=2)
            outgoing.settimeout(None)
            pair = (incoming, outgoing)
            with self.lock:
                if not self.online:
                    return
                self.connections.add(pair)
            reverse = threading.Thread(
                target=self.forward, args=(outgoing, incoming), daemon=True
            )
            reverse.start()
            self.forward(incoming, outgoing)
            reverse.join()
        except OSError:
            pass
        finally:
            with self.lock:
                self.connections.discard(pair)
            incoming.close()
            if outgoing is not None:
                outgoing.close()

    @staticmethod
    def forward(source, destination):
        try:
            while packet := source.recv(32_768):
                destination.sendall(packet)
        except OSError:
            pass
        finally:
            try:
                destination.shutdown(socket.SHUT_WR)
            except OSError:
                pass
