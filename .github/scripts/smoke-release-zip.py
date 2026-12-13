"""Start both archived Windows programs and reopen a project over local stdio."""

from contextlib import closing
from pathlib import Path
import shutil
import subprocess
import sys
from tempfile import TemporaryDirectory
from zipfile import ZipFile

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "evals"))
from continuity_recall import McpClient


class ReleaseClient(McpClient):
    def __init__(self, binary, data_dir):
        try:
            super().__init__(binary, data_dir)
        except BaseException:
            if hasattr(self, "proc"):
                self.close()
            raise

    def request(self, method, params):
        result = super().request(method, params)
        if method == "initialize":
            self.server_info = result["serverInfo"]
        return result

    def close(self):
        try:
            super().close()
        finally:
            self.proc.wait(timeout=5)
            self.proc.stdout.close()


def verify_server(client, version):
    info = client.server_info
    if (info["name"], info["version"]) != ("spindle", version):
        raise RuntimeError(f"Expected Spindle {version}, got {info}")


def smoke(archive_path, version):
    with TemporaryDirectory(prefix="spindle-release-") as temporary:
        root = Path(temporary)
        with ZipFile(archive_path) as archive:
            for name in ("spindle-mcp.exe", "spindle-harness.exe"):
                executable = root / name
                with archive.open(f"{archive_path.stem}/{name}") as entry:
                    with executable.open("wb") as binary:
                        shutil.copyfileobj(entry, binary)
                executable.chmod(0o700)
                result = subprocess.run(
                    [str(executable), "--help"], cwd=root, check=True,
                    capture_output=True, text=True, timeout=20,
                )
                if f"Usage: {executable.stem}" not in result.stdout:
                    raise RuntimeError(f"Unexpected help from {name}")

        data_dir = root / "project"
        data_dir.mkdir()
        server = root / "spindle-mcp.exe"
        name = "Release archive smoke test"
        with closing(ReleaseClient(server, data_dir)) as client:
            verify_server(client, version)
            if client.tool("list_projects", {})["projects"]:
                raise RuntimeError("Expected an empty isolated workspace")
            project = client.tool("create_project", {
                "name": name,
                "project_type": "novel",
                "genre": "mystery",
                "reader_contract": {"promise": "The riddle will be solved."},
            })
        with closing(ReleaseClient(server, data_dir)) as client:
            verify_server(client, version)
            projects = client.tool("list_projects", {})["projects"]
            if [(row["project_id"], row["name"]) for row in projects] != [
                (project["project_id"], name)
            ]:
                raise RuntimeError("Project identity changed after reopening")
        print(f"Both archive executables started and Spindle {version} reopened the project")


if __name__ == "__main__":
    archive, tag = sys.argv[1:]
    smoke(Path(archive), tag.removeprefix("v"))
