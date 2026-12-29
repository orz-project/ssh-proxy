#!/usr/bin/env python3
"""Run shared-core reliability checks against five isolated OpenSSH servers."""

import argparse
import json
import os
import pathlib
import pwd
import subprocess
import tempfile

from openssh_harness import (
    available_port,
    generate_ed25519_pair,
    sshd_executable,
    stop_processes,
    wait_for_sshd,
    write_sshd_config,
)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("agent", type=pathlib.Path)
    parser.add_argument("--cycles", type=int, default=1000)
    parser.add_argument("--evidence", type=pathlib.Path)
    args = parser.parse_args()
    if args.cycles < 1:
        parser.error("--cycles must be positive")
    agent = args.agent.resolve(strict=True)
    directory = args.evidence or pathlib.Path(tempfile.mkdtemp(prefix="spx-rel-", dir="/tmp"))
    directory = directory.resolve()
    directory.mkdir(parents=True, exist_ok=True)
    account = pwd.getpwuid(os.getuid()).pw_name
    sshd = sshd_executable()
    servers = []
    logs = []
    endpoints = []
    # Short-lived keys and a short runtime path for the agent's Unix socket.
    fixture_state = tempfile.TemporaryDirectory(prefix="spx-ssh-", dir="/tmp")
    work = pathlib.Path(fixture_state.name)
    try:
        for index in range(5):
            host = work / f"host-{index}"
            identity = work / f"identity-{index}"
            for key in (host, identity):
                generate_ed25519_pair(key)
            port = available_port()
            known_hosts = work / f"known_hosts-{index}"
            public = " ".join(host.with_suffix(".pub").read_text().split()[:2])
            known_hosts.write_text(f"[127.0.0.1]:{port} {public}\n")
            configuration = work / f"sshd-{index}.conf"
            write_sshd_config(
                configuration,
                port=port,
                host_key=host,
                authorized_keys=f"{identity}.pub",
                pid_file=work / f"sshd-{index}.pid",
                account=account,
                extra_options=[
                    "Subsystem sftp internal-sftp",
                    f"SetEnv XDG_STATE_HOME={work}/state",
                ],
            )
            log_path = directory / f"sshd-{index}.log"
            log = log_path.open("w")
            logs.append(log)
            server = subprocess.Popen(
                [sshd, "-D", "-e", "-f", str(configuration)], stdout=log, stderr=log
            )
            servers.append(server)
            wait_for_sshd(server, port, log_path)
            endpoints.append({
                "host": "127.0.0.1",
                "port": port,
                "user": account,
                "identities": [str(identity)],
                "explicit_identity": True,
                "known_hosts": [str(known_hosts)],
                "auth": "Key",
            })
        direct = {"relay": endpoints[-1], "agent_path": str(agent), "retry": "off"}
        fixture = {
            "direct": direct,
            "four_jumps": {**direct, "jumps": endpoints[:-1]},
            "cycles": args.cycles,
        }
        path = work / "fixture.json"
        path.write_text(json.dumps(fixture, indent=2) + "\n")
        environment = {**os.environ, "SSH_PROXY_RELIABILITY_CONFIG": str(path)}
        command = [
            "cargo", "test", "--locked", "-p", "ssh-proxy-core",
            "--test", "openssh_reliability", "--", "--ignored", "--nocapture",
        ]
        with (directory / "reliability.log").open("w") as output:
            process = subprocess.Popen(
                command, env=environment, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True
            )
            for line in process.stdout:
                print(line, end="", flush=True)
                output.write(line)
                output.flush()
            status = process.wait()
        print(f"Reliability evidence {directory}", flush=True)
        if status:
            raise SystemExit(status)
    finally:
        stop_processes(servers)
        for log in logs:
            log.close()
        fixture_state.cleanup()


if __name__ == "__main__":
    main()
