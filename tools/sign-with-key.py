import ctypes
import os
import resource
import signal
import subprocess
import sys

PR_SET_PDEATHSIG = 1
MFD_NOEXEC_SEAL = 8
CORE_PATTERN = "/proc/sys/kernel/core_pattern"


def fail(message):
    print(f"sign-fit: {message}", file=sys.stderr)
    sys.exit(1)


def refuse(message):
    fail(f"{message}; the key is not read, and it is never written to a file instead")


def die_with(parent):
    if libc.prctl(PR_SET_PDEATHSIG, signal.SIGKILL, 0, 0, 0) != 0 or os.getppid() != parent:
        os._exit(125)


def limit_core_dumps():
    try:
        with open(CORE_PATTERN) as f:
            pattern = f.read(1)
    except OSError:
        pattern = "|"
    if pattern == "@":
        refuse("this kernel sends core dumps to a socket, which no limit stops")
    if resource.getrlimit(resource.RLIMIT_CORE)[1] != 0:
        resource.setrlimit(resource.RLIMIT_CORE, (1, 1))
    elif pattern == "|":
        refuse("this kernel pipes core dumps to a program, which only a core limit of 1 stops, and the hard limit is 0")


def anonymous_file():
    try:
        try:
            fd = os.memfd_create("opendot-fit-key", os.MFD_CLOEXEC | MFD_NOEXEC_SEAL)
        except OSError:
            fd = os.memfd_create("opendot-fit-key", os.MFD_CLOEXEC)
        os.fchmod(fd, 0o600)
        path = f"/proc/{os.getpid()}/fd/{fd}"
        if not os.readlink(path).startswith("/memfd:opendot-fit-key"):
            refuse(f"{path} is not the anonymous file")
        os.close(os.open(path, os.O_RDONLY))
    except (AttributeError, OSError) as e:
        refuse(f"no anonymous file in memory ({e})")
    return fd, path


def run(command, **options):
    try:
        done = subprocess.run(command, preexec_fn=lambda: die_with(helper), **options)
    except (OSError, subprocess.SubprocessError) as e:
        fail(f"cannot run {command[0]}: {e}")
    if caught:
        signal.signal(caught[0], signal.SIG_DFL)
        os.kill(helper, caught[0])
    return done


if len(sys.argv) != 8:
    fail("usage: sign-with-key.py PARENT_PID OPENSSL MKIMAGE KEY CRT FIT LOG")
parent, openssl, mkimage, key, crt, fit, log = sys.argv[1:]
if not sys.platform.startswith("linux"):
    refuse(f"{sys.platform} has no anonymous files in memory")
helper = os.getpid()
libc = ctypes.CDLL(None)
if libc.prctl(PR_SET_PDEATHSIG, signal.SIGKILL, 0, 0, 0) != 0:
    refuse("the kernel cannot end this process with sign-fit.sh")
if os.getppid() != int(parent):
    refuse("sign-fit.sh is not the parent of this process")
limit_core_dumps()
fd, path = anonymous_file()

caught = []
for number in (signal.SIGHUP, signal.SIGINT, signal.SIGTERM):
    if signal.getsignal(number) != signal.SIG_IGN:
        signal.signal(number, lambda n, frame: caught.append(n))

passin = ["-passin", "file:" + os.environ["PASS_FILE"]] if os.environ.get("PASS_FILE") else []
if run([openssl, "pkey", "-in", key, *passin], stdout=fd).returncode != 0:
    fail(f"{key} could not be decrypted")
public = run([openssl, "pkey", "-in", path, "-pubout"], stdout=subprocess.PIPE)
if public.returncode != 0 or not public.stdout:
    fail(f"{key} is not a private key")
text = run([openssl, "pkey", "-pubin", "-noout", "-text"], input=public.stdout, stdout=subprocess.PIPE)
if text.returncode != 0 or b"(4096 bit" not in text.stdout.split(b"\n")[0]:
    fail(f"{key} is not an RSA-4096 key")
certified = run([openssl, "x509", "-in", crt, "-noout", "-pubkey"], stdout=subprocess.PIPE)
if certified.returncode != 0 or certified.stdout != public.stdout:
    fail(f"{os.path.basename(key)} and {os.path.basename(crt)} do not match")

with open(log, "wb") as out:
    signed = run([mkimage, "-F", "-G", path, fit], stdout=out, stderr=out)
if signed.returncode != 0:
    with open(log, errors="replace") as f:
        sys.stderr.write(f.read())
    fail("mkimage could not sign the FIT")
