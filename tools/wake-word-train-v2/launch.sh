#!/bin/sh
# SPDX-License-Identifier: MIT OR Apache-2.0
set -eu
D=/workspace/od-wakeword3
case ${RUN_KIND:-full} in full|pilot) ;; *) exit 2 ;; esac
R=$D/run/round4/astra/${RUN_KIND:-full}
T=$(dirname "$(realpath "$0")")
mkdir -p "$R/tmp" "$R/locked"
export TMPDIR="$R/tmp" KERAS_HOME="$R/keras" MPLCONFIGDIR="$R/mpl" XDG_CACHE_HOME="$R/cache"
export HF_HUB_OFFLINE=1 OPENBLAS_NUM_THREADS=1 OMP_NUM_THREADS=1 PYTHONDONTWRITEBYTECODE=1 PYTHONHASHSEED=0
export TF_ENABLE_ONEDNN_OPTS=1 TF_NUM_INTRAOP_THREADS=3 TF_NUM_INTEROP_THREADS=1 TF_CPP_MIN_LOG_LEVEL=2
export PYTHONPATH="$T:$T/../wake-word-bench:$D/run/port/tools/wake-word-train:$D/run/astra-pq"
export HOLD=1190 NEED_MB=${NEED_MB:-64}
task=$1
shift
exec "$D/bin/heavy.sh" sh -ec '
    "$1/bin/guard.sh" "$NEED_MB"
    shift
    exec /workspace/od-wakeword/venv-train/bin/python -Bu -c "\
import sys,runpy
sys.path.extend([\"/workspace/od-wakeword2/venv-asr/lib/python3.12/site-packages\",\"/workspace/od-wakeword/venv-prep/lib/python3.12/site-packages\"])
sys.argv=sys.argv[1:]
if sys.argv[0].endswith((\"/evaluate.py\", \"/measure.py\", \"/replay.py\", \"/rehearse.py\", \"/provenance.py\", \"/rank.py\", \"/summary.py\")):
    import json,replay
    from inputs import OUT,digest
    pins=json.loads((OUT/\"trained.json\").read_bytes())
    frozen=json.loads((OUT/\"freeze.json\").read_bytes())
    exe=OUT/\"locked/sweep\"
    if not exe.exists() and replay.SWEEP.is_file() and digest(replay.SWEEP)==frozen[\"inputs\"][\"sweep\"]:
        replay.SWEEP.rename(exe)
    if digest(exe)!=frozen[\"inputs\"][\"sweep\"]:
        raise ValueError(\"sweep executable changed\")
    replay.SWEEP=exe
    if sys.argv[0].endswith((\"/evaluate.py\", \"/measure.py\")):
        tested=json.loads((OUT/\"feeds.json\").read_bytes())[\"results\"]
        if {k:r[\"model\"] for k,r in tested.items()}!=pins:
            raise ValueError(\"feed parity required\")
runpy.run_path(sys.argv[0],run_name=\"__main__\")" "$@"
' launch "$D" "$T/$task.py" "$@"
