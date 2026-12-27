"""Builds ANGLE from Google's source: Direct3D 11 only, with MSYS2's gcc.

    python glfix/angle/build.py WORK_FOLDER OUT_FOLDER MSYS2_FOLDER

ANGLE is what a VM's graphics go through, so it must be a current one: holes in
it are found every month. For a new one, take the revision that the newest
Chrome is built from (ANGLE's branch chromium/NUMBER, the third part of Chrome's
version) and the zlib that its DEPS file names, and change them here.
"""
import os, shutil, subprocess, sys
from pathlib import Path

CHROMIUM = "156.0.8078.159"
GOOGLE = "https://chromium.googlesource.com"
PARTS = {
    "angle": (f"{GOOGLE}/angle/angle", "2a315502958c6e7ec3027e57f3d9b395ffa37f2a"),
    "zlib": (f"{GOOGLE}/chromium/src/third_party/zlib", "456ae730017b9b4bd3371927abc82627fd51feef"),
}
HERE = Path(__file__).resolve().parent


def fetch(folder, url, commit):
    git = lambda *a: subprocess.run(["git", "-C", str(folder), *a], check=True, stdout=subprocess.PIPE, text=True).stdout.strip()
    if not (folder / ".git").exists():
        folder.mkdir(parents=True, exist_ok=True)
        git("init", "-q")
        git("config", "core.autocrlf", "false")
        git("config", "core.longpaths", "true")
    have = subprocess.run(["git", "-C", str(folder), "cat-file", "-e", commit], stderr=subprocess.DEVNULL).returncode == 0
    if not have:
        git("fetch", "-q", "--depth", "1", url, commit)
    # Git itself checks that what came is what this number stands for.
    git("checkout", "-q", "-f", commit)
    if git("rev-parse", "HEAD") != commit or git("status", "--porcelain", "--untracked-files=no"):
        sys.exit(f"{folder} is not at {commit}")


def change(file, *pairs):
    s = file.read_text(encoding="utf8")
    for old, new in pairs:
        if old not in s:
            sys.exit(f"{file} has changed: no {old!r}")
        s = s.replace(old, new)
    file.write_text(s, encoding="utf8", newline="\n")


def prepare(work):
    a = work / "angle"
    for name, (url, commit) in PARTS.items():
        fetch(work / name, url, commit)
    shutil.copy(HERE / "dot.gn", a / ".gn")
    shutil.copy(HERE / "overrides.gni", a / "build_overrides/angle.gni")
    (a / "build/config").mkdir(parents=True, exist_ok=True)
    (a / "build/toolchain").mkdir(parents=True, exist_ok=True)
    shutil.copy(HERE / "BUILDCONFIG.gn", a / "build/config/BUILDCONFIG.gn")
    shutil.copy(HERE / "toolchain/BUILD.gn", a / "build/toolchain/BUILD.gn")
    z = a / "third_party/zlib"
    shutil.rmtree(z, ignore_errors=True)
    shutil.copytree(work / "zlib", z, ignore=shutil.ignore_patterns(".git", "test", "BUILD.gn"))
    shutil.copy(HERE / "zlib.gn", z / "BUILD.gn")
    # Switches and names that only Microsoft's compiler knows.
    change(a / "BUILD.gn",
        ("  # Enable more default warnings on Windows.\n  if (is_win) {", "  if (false) {"),
        ('cflags = [ "/wd4718" ]', "cflags = []"), ('cflags += [ "/wd4530" ]', "cflags += []"),
        ("synchronization.lib", "synchronization"), ("setupapi.lib", "setupapi"), ("dxgi.lib", "dxgi"),
        ("gdi32.lib", "gdi32"), ("user32.lib", "user32"), ("dxguid.lib", "dxguid"),
        ('sources += [ "src/libGLESv2/${invoker.output_name}_autogen.def" ]',
         'ldflags = [ rebase_path("src/libGLESv2/${invoker.output_name}_autogen.def", root_build_dir) ]'),
        ('sources += [ "src/libEGL/libEGL_autogen.def" ]',
         'ldflags = [ rebase_path("src/libEGL/libEGL_autogen.def", root_build_dir) ]'),
        ("    sources += invoker.sources\n", "    sources += invoker.sources\n    ldflags = invoker.ldflags\n"),
        # Only Vulkan and the tests use these.
        ('    "$angle_root/src/common/spirv:angle_spirv_headers",\n', ""),
        ("if (angle_standalone || build_with_chromium ||\n    build_angle_end2end_tests_library) {", "if (false) {"))
    change(a / "src/libANGLE/renderer/d3d/BUILD.gn", ("dxguid.lib", "dxguid"))
    # Code that gcc reads more strictly than Google's compiler does.
    change(a / "src/compiler/translator/IntermNode.cpp",
        ("[checkedArraySize.ValueOrDie()]", "[static_cast<size_t>(checkedArraySize.ValueOrDie())]"))


ARGS = """angle_enable_gl=false angle_enable_vulkan=false angle_enable_null=false angle_enable_wgpu=false
angle_enable_swiftshader=false angle_enable_essl=false angle_enable_glsl=false angle_build_tests=false
angle_standalone=true""".split()


def main(work, out, msys):
    work, out = Path(work).resolve(), Path(out).resolve()
    prepare(work)
    env = {**os.environ, "MSYSTEM": "UCRT64", "CHERE_INVOKING": "1", "MSYS2_PATH_TYPE": "minimal"}
    # Sixteen at a time: some files need more than 1 GB of memory each.
    run = f"gn gen out/r --args='{' '.join(ARGS)}' && ninja -k 0 -C out/r -j {os.environ.get('JOBS', 16)} libEGL libGLESv2"
    subprocess.run([str(Path(msys) / "usr/bin/bash.exe"), "-lc", run], cwd=work / "angle", env=env, check=True)
    out.mkdir(parents=True, exist_ok=True)
    for name in ("libEGL.dll", "libGLESv2.dll"):
        shutil.copy(work / "angle/out/r" / name, out)


if __name__ == "__main__":
    main(*sys.argv[1:])
