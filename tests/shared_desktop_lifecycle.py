"""Platform-neutral shared-desktop lifecycle assertions.

Both the Windows and Linux acceptance tests use these; window inspection and
process control stay in the platform tests.
"""


def assert_single_host(clients):
    """Every client is bridged to the same windowed host, in other processes."""
    status = [client.tool("lotus_status", {}) for client in clients]
    (host_pid,) = {entry["frontend_pid"] for entry in status}
    assert all(entry["frontend"] == "windowed" for entry in status), status
    assert all(client.process.pid != host_pid for client in clients)
    return host_pid


def shared_session(creator, reader):
    """A session created by one connection is visible to another."""
    session = creator.tool("lotus_create_session", {"kind": "secondary"})["session"]
    assert session in {row["id"] for row in reader.tool("lotus_list_sessions", {})}
    return session


def session_worker_pid(client, session):
    """The worker PID of one shared session, as another connection sees it."""
    row = next(row for row in client.tool("lotus_list_sessions", {}) if row["id"] == session)
    pid = row["telemetry"]["pid"]
    assert pid
    return pid


def assert_worker_survives(client, session, worker_pid):
    """A client disconnect must not disturb the worker other clients share."""
    assert session_worker_pid(client, session) == worker_pid
