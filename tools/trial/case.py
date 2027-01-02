import importlib.util
import pathlib
import sys

spec = importlib.util.spec_from_file_location("check", pathlib.Path("tools/ha-wake-latency-check.py").resolve())
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)
module.RING = (sys.argv.pop(1),)
module.chain.check_run.run(module.main)
