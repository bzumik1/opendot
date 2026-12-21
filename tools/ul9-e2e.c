#define _GNU_SOURCE
#include <unistd.h>
#include <linux/filter.h>
#include <linux/seccomp.h>
#include <sys/prctl.h>
#include <sys/syscall.h>
static int refusal, rejected, errpipe[2];
static int e2e_redirect(int fd, int dst)
{
    if (dst == 2 && rejected)
        fd = errpipe[1];
    if (dst == 2 && refusal) {
        struct sock_filter code[] = {
            BPF_STMT(BPF_LD | BPF_W | BPF_ABS, 0),
            BPF_JUMP(BPF_JMP | BPF_JEQ | BPF_K, SYS_socket, 0, 1),
            BPF_STMT(BPF_RET | BPF_K, SECCOMP_RET_KILL_PROCESS),
            BPF_STMT(BPF_RET | BPF_K, SECCOMP_RET_ALLOW),
        };
        struct sock_fprog filter = {4, code};
        if (prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) ||
            prctl(PR_SET_SECCOMP, SECCOMP_MODE_FILTER, &filter))
            _exit(126);
        fd = errpipe[1];
    }
    return dup2(fd, dst);
}
#define dup2 e2e_redirect
#define UL9_ASSIST_TEST
#include "ul9-assist.c"
#undef dup2
static int child = -1, bad, missing, lost, posted;
static pid_t observe(pid_t pid, int *status)
{
    pid_t r = fake_reap(pid, status);
    if (!refusal && !missing && !posted && !access("opened", F_OK)) {
        bad |= fk.writes != STEPS;
        kmsg_post(KN_E0);
        kmsg_post(KN_E1);
        posted = 1;
    }
    if (r == pid && posted) {
        kmsg_post(KN_E2);
        kmsg_post(KN_E3);
    }
    if (r == pid)
        child = WIFEXITED(*status) ? WEXITSTATUS(*status) : 128 + WTERMSIG(*status);
    return r;
}
static int mixer(int fd, unsigned long req, void *arg)
{
    if (req == SNDRV_CTL_IOCTL_ELEM_WRITE) {
        struct snd_ctl_elem_value *v = arg;
        bad |= (!v->value.integer.value[0]) != (child >= 0);
    }
    return fake_ioctl(fd, req, arg);
}
int main(int argc, char **argv)
{
    char *args[] = {"ul9-assist", "127.0.0.1:1234", "02:00:00:00:00:01", "dot-5", NULL};
    struct backend be = fake_backend;
    char events[TEXT_MAX], writes[TEXT_MAX], want[TEXT_MAX], diag[TEXT_MAX], msg[1024] = {0};
    if (argc != 2 || pipe(errpipe) || !freopen("diag", "w", stderr))
        return 2;
    refusal = !strcmp(argv[1], "refusal");
    lost = !strcmp(argv[1], "disconnect");
    rejected = !strcmp(argv[1], "reject");
    missing = !strcmp(argv[1], "missing");
    alarm(12);
    fake_reset();
    be.reap = observe;
    be.ctl_ioctl = mixer;
    int rc = ul9_session_main(4, args, &be);
    close(errpipe[1]);
    int evidence = read(errpipe[0], msg, sizeof msg - 1) > 0 &&
        strstr(msg, "UL9 unavailable: Switch") && strstr(msg, "unverified microphone mute switch");
    slurp("events", events, sizeof events);
    slurp("diag", diag, sizeof diag);
    writes_of(events, writes);
    exp_writes(want, refusal ? 0 : STEPS, 1);
    int kernel = strstr(events, "kmsg opened") && strstr(events, "kmsg seek") &&
        strstr(events, "kmsg read") && strstr(events, "kmsg closed") && !strstr(events, "violation");
    kernel &= fm.seq == (refusal || missing ? 1000 : 1004);
    char proof[32] = {0};
    if (!refusal)
        slurp("proof", proof, sizeof proof);
    int ready = !!strstr(diag, "Speak now.");
    bad |= rejected && (!strstr(msg, "refused by the client") || strstr(msg, "ready to speak"));
    bad |= !!strstr(diag, "Home Assistant may have acted.") != (!refusal && rc != 0);
    int restored = !!strstr(diag, "restore=verified");
    printf("%s supervisor=%d child=%d writes=%d evidence_refusal=%d kernel=%d ready=%d restored=%d order=%d\n",
        argv[1], rc, child, fk.writes, evidence, kernel, ready, restored, !bad && !strcmp(writes, want));
    return bad || !kernel || strcmp(writes, want) || (refusal ?
        rc != 11 || child != 1 || !evidence || fk.writes || ready :
        rc != (lost || rejected ? 11 : missing ? 12 : 0) || child != (lost || rejected) || ready == rejected || restored == missing ||
        fk.writes != 16 || strcmp(proof, rejected ? "rejected" : lost ? "lost" : "drained") ||
        (missing && !strstr(diag, "restore=unconfirmed")));
}
