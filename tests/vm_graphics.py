"""What programs in a VM get from the graphics card, and that what was closed
off for safety is closed off.

    MICROMAN_APP=... python tests/vm_graphics.py
"""
import re, sys, time
import runner
from runner import *

private_desktop()
with Runner(APP, test_system()) as vm:
    check("the graphics card is used", vm.status["gpu"], vm.status)
    vm.run("sudo apt-get update -qq; sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends mesa-utils vulkan-tools mesa-vulkan-drivers >/dev/null 2>&1; echo", 150)
    x = "export DISPLAY=:0 XAUTHORITY=$(ls -t ~/.Xauthority /tmp/serverauth.* 2>/dev/null | head -1); "
    info = vm.run(x + "glxinfo -B 2>&1", 60)
    check("OpenGL is drawn by the card", "virgl" in info.lower(), "\n".join(l for l in info.splitlines() if "string" in l or "Device" in l) or info)
    gears = vm.run(x + "timeout 12 env vblank_mode=0 glxgears 2>&1", 40)
    check("it draws", [float(f) for f in re.findall(r"= ([\d.]+) FPS", gears) if float(f) > 60], gears)
    vk = vm.run("vulkaninfo 2>&1", 60)
    check("no way to the PC's Vulkan driver", "Venus" not in vk and "+host_visible" not in vm.run("sudo dmesg | grep 'drm. features'"), vk[-300:])
    check("no video decoding", "0" == vm.run("sudo dmesg | grep -ci 'virtio_gpu.*video'"))
    time.sleep(1)
    check("nothing went wrong", not vm.status.get("error"), vm.status.get("error"))
sys.exit(runner.bad)
