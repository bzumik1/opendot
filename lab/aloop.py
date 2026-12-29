import ctypes, re, sys
from ctypes import byref, c_char_p, c_int, c_long, c_uint, c_ulong, c_void_p

sizes = [int(m[1]) for line in open(sys.argv[1]) if (m := re.search(r"SIM block \d+ .*device took (\d+) frames", line))]
blocks = [1920] * 6
if sizes:
    taken = sizes[:4]
    blocks = [taken[0]] + [1920] * 5
a = ctypes.CDLL("libasound.so.2")
a.snd_pcm_writei.restype = c_long
a.snd_pcm_avail.restype = c_long

def check(code):
    assert code >= 0, code

pcm = c_void_p()
check(a.snd_pcm_open(byref(pcm), b"hw:Loopback,0,0", 0, 0))
hw = c_void_p()
check(a.snd_pcm_hw_params_malloc(byref(hw)))
check(a.snd_pcm_hw_params_any(pcm, hw))
check(a.snd_pcm_hw_params_set_access(pcm, hw, 3))
check(a.snd_pcm_hw_params_set_format(pcm, hw, 2))
check(a.snd_pcm_hw_params_set_channels(pcm, hw, 2))
check(a.snd_pcm_hw_params_set_rate(pcm, hw, 96000, 0))
check(a.snd_pcm_hw_params_set_period_size(pcm, hw, c_ulong(960), 0))
check(a.snd_pcm_hw_params_set_buffer_size(pcm, hw, c_ulong(7680)))
check(a.snd_pcm_hw_params(pcm, hw))
sw = c_void_p()
check(a.snd_pcm_sw_params_malloc(byref(sw)))
check(a.snd_pcm_sw_params_current(pcm, sw))
check(a.snd_pcm_sw_params_set_avail_min(pcm, sw, c_ulong(960)))
check(a.snd_pcm_sw_params_set_start_threshold(pcm, sw, c_ulong(7680)))
check(a.snd_pcm_sw_params_set_stop_threshold(pcm, sw, c_ulong(7680)))
check(a.snd_pcm_sw_params(pcm, sw))
check(a.snd_pcm_prepare(pcm))
names = {2: "PREPARED", 3: "RUNNING", 4: "XRUN"}
total = 0
for number, frames in enumerate(blocks, 1):
    data = ctypes.create_string_buffer(frames * 4)
    done = 0
    while done < frames:
        wrote = a.snd_pcm_writei(pcm, byref(data, done * 4), c_ulong(frames - done))
        check(wrote)
        done += wrote
    total += done
    state = a.snd_pcm_state(pcm)
    print(f"ALOOP block {number}: {frames} frames written, {total} in all, state after {names.get(state, state)}, avail {a.snd_pcm_avail(pcm)}")
a.snd_pcm_drop(pcm)
