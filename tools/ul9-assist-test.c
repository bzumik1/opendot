#define UL9_ASSIST_TEST
#include "ul9-assist.c"

#define LISTEN "127.0.0.1:1234"
#define MAC "02:00:00:00:00:01"

static char mode[64];
static int reaped, violation, settle_calls;

static int credentials(void)
{
	int pair[2], one = 1;

	if (socketpair(AF_UNIX, SOCK_SEQPACKET, 0, pair) ||
	    setsockopt(pair[0], SOL_SOCKET, SO_PASSCRED, &one, sizeof one) ||
	    send(pair[1], "A", 1, 0) != 1 || receive_packet(pair[0], getpid()) != REQUEST ||
	    send(pair[1], "S", 1, 0) != 1 || receive_packet(pair[0], getpid()) != SPEAK ||
	    send(pair[1], "S", 1, 0) != 1 || receive_packet(pair[0], getpid() + 1) != INVALID ||
	    send(pair[1], "", 0, 0) != 0 || receive_packet(pair[0], getpid()) != INVALID ||
	    close(pair[1]) || receive_packet(pair[0], getpid()) != ENDED)
		return 1;
	return close(pair[0]) != 0;
}

static int is_mode(const char *name)
{
	return !strcmp(mode, name);
}

static int synthetic(int argc, char **argv)
{
	const char *want[] = { CHILD_PATH, "serve-ul9", LISTEN, MAC, "./api.key", "--button-only",
		"tlv320adc5140", "0", "/dev/input/event0", "/sys/bus/i2c/devices/3-0008",
		"--action-once-fd3", "--name", "dot-5" };
	int i, type;
	socklen_t len = sizeof type;
	char b[2];

	if (argc != (int)(sizeof want / sizeof *want) || *environ)
		return 90;
	for (i = 0; i < argc; i++)
		if (strcmp(argv[i], want[i]))
			return 91;
	if (getsockopt(3, SOL_SOCKET, SO_TYPE, &type, &len) || type != SOCK_SEQPACKET)
		return 92;
	for (i = 4; i <= 256; i++)
		if (fcntl(i, F_GETFD) != -1 || errno != EBADF)
			return 93;
	slurp("mode", mode, sizeof mode);
	touch("started");
	if (is_mode("queued") || is_mode("premature") || is_mode("abandoned")) {
		send(3, "A", 1, MSG_NOSIGNAL);
		if (is_mode("premature"))
			send(3, "S", 1, MSG_NOSIGNAL);
		else if (is_mode("queued"))
			send(3, "A", 1, MSG_NOSIGNAL);
		else
			close(3);
		touch("queued");
		pause();
		return 98;
	}
	if (is_mode("rights")) {
		union { struct cmsghdr align; char data[CMSG_SPACE(sizeof(int))]; } buf = { 0 };
		struct iovec iov = { "A", 1 };
		struct msghdr msg = { .msg_iov = &iov, .msg_iovlen = 1,
			.msg_control = buf.data, .msg_controllen = sizeof buf.data };
		struct cmsghdr *c = CMSG_FIRSTHDR(&msg);
		int fd = 0;

		c->cmsg_level = SOL_SOCKET;
		c->cmsg_type = SCM_RIGHTS;
		c->cmsg_len = CMSG_LEN(sizeof fd);
		memcpy(CMSG_DATA(c), &fd, sizeof fd);
		if (sendmsg(3, &msg, MSG_NOSIGNAL) != 1)
			return 99;
		touch("rights");
		pause();
		return 100;
	}
	if (is_mode("exit"))
		return 0;
	if (is_mode("idle") || is_mode("hang"))
		signal(SIGTERM, SIG_IGN);
	if (is_mode("idle"))
		for (;;)
			pause();
	if (is_mode("noise"))
		kmsg_post(KN_E0);
	if (is_mode("drift"))
		usleep(50000);
	if (is_mode("early"))
		send(3, "S", 1, MSG_NOSIGNAL);
	else if (is_mode("bad"))
		send(3, "R", 1, MSG_NOSIGNAL);
	else if (is_mode("long"))
		send(3, "AA", 2, MSG_NOSIGNAL);
	else if (is_mode("empty"))
		send(3, "", 0, MSG_NOSIGNAL);
	else if (send(3, "A", 1, MSG_NOSIGNAL) != 1)
		return 94;
	if (is_mode("lost")) {
		while (access("enabling", F_OK))
			usleep(1000);
		close(3);
		touch("lost");
		pause();
		return 97;
	}
	if (recv(3, b, sizeof b, 0) != 1 || b[0] != 'R')
		return 95;
	touch("received");
	if (is_mode("ceiling"))
		usleep(500000);
	if (!is_mode("silent") && send(3, is_mode("long-s") ? "SS" : "S",
	    is_mode("long-s") ? 2 : 1, MSG_NOSIGNAL) < 0)
		return 96;
	if (is_mode("twice"))
		send(3, "S", 1, MSG_NOSIGNAL);
	if (is_mode("ceiling"))
		usleep(500000);
	if (is_mode("prompt"))
		usleep(150000);
	if (is_mode("hang"))
		for (;;)
			pause();
	if (is_mode("close")) {
		close(3);
		usleep(400000);
		return 0;
	}
	kmsg_script((is_mode("missing") || is_mode("last")) ? "0 1 2" : "0 1 2 3");
	if (is_mode("settle-live")) {
		close(3);
		touch("closed");
		for (;;)
			pause();
	}
	if (is_mode("extra"))
		kmsg_post(KN_E0);
	if (is_mode("duplicate"))
		send(3, "A", 1, MSG_NOSIGNAL);
	if (is_mode("empty-after"))
		send(3, "", 0, MSG_NOSIGNAL);
	return is_mode("nonzero") ? 1 : 0;
}

static pid_t observed_reap(pid_t pid, int *status)
{
	pid_t r;

	if (is_mode("rights"))
		while (access("rights", F_OK))
			usleep(1000);
	if (is_mode("queued") || is_mode("premature") || is_mode("abandoned"))
		while (access("queued", F_OK))
			usleep(1000);
	if (fk.writes == STEPS && (is_mode("settle-ok") || is_mode("settle-live"))) {
		siginfo_t info;

		if (++settle_calls == 1) {
			if (is_mode("settle-live")) {
				while (access("closed", F_OK))
					usleep(1000);
			} else if (waitid(P_PID, pid, &info, WEXITED | WNOWAIT)) {
				violation = 1;
			}
		}
		if (settle_calls == 5 && is_mode("settle-live") &&
		    waitid(P_PID, pid, &info, WEXITED | WNOWAIT))
			violation = 1;
		if (settle_calls <= 2)
			return 0;
		if (settle_calls == 3) {
			usleep((EXIT_SETTLE_MS + 10) * 1000);
			errno = EINTR;
			return -1;
		}
	}
	if (fk.writes == STEPS && is_mode("at-reap")) {
		siginfo_t info;

		if (waitid(P_PID, pid, &info, WEXITED | WNOWAIT))
			violation = 1;
	}
	r = fake_reap(pid, status);
	if (r == pid && is_mode("signal") && raise(SIGTERM))
		violation = 1;
	if (r == pid && (is_mode("expired-reap") || is_mode("disconnect") ||
	    is_mode("unknown")) && (!WIFEXITED(*status) || WEXITSTATUS(*status)))
		violation = 1;
	if (r == pid && is_mode("settle-live") &&
	    (!WIFSIGNALED(*status) || WTERMSIG(*status) != SIGTERM || settle_calls != 5))
		violation = 1;
	if (r == pid && is_mode("expired-reap"))
		usleep((ACTIVE_MS + 10) * 1000);
	if (r == pid && is_mode("disconnect") && close(1))
		violation = 1;
	if (r == pid && is_mode("unknown")) {
		errno = ECHILD;
		return -1;
	}

	if (is_mode("drift"))
		fk_find(want_steps[0])->value = 1;
	if (r == pid)
		reaped = 1;
	return r;
}

static int observed_ioctl(int fd, unsigned long req, void *arg)
{
	if (req == SNDRV_CTL_IOCTL_ELEM_WRITE) {
		struct snd_ctl_elem_value *v = arg;

		if ((!v->value.integer.value[0]) != reaped || access("started", F_OK))
			violation = 1;
	}
	if (req == SNDRV_CTL_IOCTL_ELEM_READ && !reaped) {
		if (is_mode("lost") && fk.writes == 2) {
			touch("enabling");
			while (access("lost", F_OK))
				usleep(1000);
		}
		if ((is_mode("slow") && fk.writes == 2) ||
		    (is_mode("slow-ready") && fk.reads == 2 * CONTROLS + STEPS))
			usleep((GRANT_MS + 50) * 1000);
	}
	return fake_ioctl(fd, req, arg);
}

static int scenario(const char *name, int expected, int attempts, int reply)
{
	struct backend be = fake_backend;
	char *args[] = { "ul9-assist", LISTEN, MAC, "dot-5", NULL };
	char events[TEXT_MAX], actual[TEXT_MAX], want[TEXT_MAX];
	int fd, rc;

	alarm(6);
	fake_reset();
	strcpy(mode, name);
	fd = open("diag", O_WRONLY | O_CREAT | O_TRUNC, 0600);
	if (fd < 0 || dup2(fd, 2) < 0)
		return 2;
	close(fd);
	unlink("events");
	unlink("started");
	unlink("queued");
	unlink("rights");
	unlink("received");
	unlink("enabling");
	unlink("lost");
	unlink("closed");
	fd = open("mode", O_WRONLY | O_CREAT | O_TRUNC, 0600);
	if (fd < 0 || write(fd, name, strlen(name)) != (ssize_t)strlen(name) ||
	    dup2(fd, 256) < 0)
		return 2;
	close(fd);
	be.reap = observed_reap;
	be.ctl_ioctl = observed_ioctl;
	if (is_mode("partial") || is_mode("restore")) {
		ft.fail_write = is_mode("partial") ? 4 : 9;
		ft.fail_count = 1;
		ft.applied = 1;
		ft.fail_errno = EIO;
	}
	if (is_mode("stop")) {
		ft.signal_write = 3;
		ft.signal = SIGQUIT;
	}
	if (is_mode("sticky") || is_mode("rollback-fault")) {
		ft.kinject_write = is_mode("sticky") ? 2 : STEPS + 1;
		ft.kinject = KN_WARNING;
	}
	if (is_mode("success"))
		ft.reap_eintr = 2;
	if (is_mode("last")) {
		ft.kreap_on = 1;
		ft.kreap = KN_E3;
	}
	if (is_mode("denied")) {
		ft.kinject_read = 2 * CONTROLS + STEPS + 1;
		ft.kinject = KN_WARNING;
	}
	if (is_mode("late"))
		ft.reap_hold_ms = ACTIVE_MS + TERM_GRACE_MS + KILL_WAIT_MS + 300;
	rc = ul9_session_main(4, args, &be);
	slurp("diag", actual, sizeof actual);
	const char *warning = "Home Assistant may have acted. Check the result before repeating the command.";
	const char *notice = strstr(actual, warning);
	if (!!notice != (reply && expected != 0) || (notice && strstr(notice + 1, warning)))
		return 5;
	if ((is_mode("signal") && !strstr(actual, "result=failed restore=verified writes=16 signal=15\n")) ||
	    (is_mode("unknown") && (!strstr(actual, "cannot be reaped") ||
	    !strstr(actual, "restore=unknown"))) ||
	    (is_mode("prompt") && !strstr(actual, "Speak now.")) ||
	    (is_mode("at-reap") && strstr(actual, "Speak now.")) ||
	    (is_mode("late") && !strstr(actual, "still unreaped")))
		return 4;
	slurp("events", events, sizeof events);
	writes_of(events, actual);
	exp_writes(want, attempts, !is_mode("unknown"));
	if (is_mode("rights") && access("rights", F_OK))
		return 3;
	return rc != expected || violation || (reaped == is_mode("unknown")) || access("started", F_OK) ||
	       (!access("received", F_OK)) != reply || strcmp(actual, want);
}

int main(int argc, char **argv)
{
	static const struct { const char *name; int rc, attempts, reply; } cases[] = {
		{ "premature", 11, 0, 0 }, { "lost", 11, 2, 0 }, { "ceiling", 11, 8, 1 },
		{ "early", 11, 0, 0 }, { "silent", 11, 8, 1 }, { "twice", 11, 8, 1 },
		{ "long-s", 11, 8, 1 }, { "last", 0, 8, 1 }, { "prompt", 0, 8, 1 },
		{ "at-reap", 0, 8, 1 }, { "slow", 11, 2, 0 }, { "slow-ready", 11, 8, 0 },
		{ "denied", 12, 8, 0 }, { "late", 11, 8, 1 },
		{ "rights", 11, 0, 0 }, { "settle-ok", 0, 8, 1 }, { "settle-live", 11, 8, 1 },
		{ "expired-reap", 11, 8, 1 }, { "disconnect", 11, 8, 1 },
		{ "rollback-fault", 12, 8, 1 },
		{ "queued", 11, 0, 0 }, { "abandoned", 11, 0, 0 }, { "unknown", 12, 8, 1 },
		{ "success", 0, 8, 1 }, { "exit", 11, 0, 0 }, { "idle", 11, 0, 0 },
		{ "bad", 11, 0, 0 }, { "long", 11, 0, 0 }, { "empty", 11, 0, 0 },
		{ "noise", 11, 0, 0 }, { "drift", 11, 0, 0 }, { "partial", 11, 4, 0 },
		{ "stop", 11, 3, 0 }, { "sticky", 12, 2, 0 }, { "restore", 12, 8, 1 },
		{ "nonzero", 11, 8, 1 }, { "signal", 11, 8, 1 }, { "hang", 11, 8, 1 },
		{ "close", 11, 8, 1 }, { "missing", 12, 8, 1 }, { "extra", 12, 8, 1 },
		{ "duplicate", 11, 8, 1 }, { "empty-after", 11, 8, 1 }
	};
	size_t i;
	int bad = 0;
	char *extra[] = { "ul9-assist", LISTEN, MAC, "dot-5", "extra", NULL };

	if (!strcmp(argv[0], CHILD_PATH))
		return synthetic(argc, argv);
	if (argc == 2 && !strcmp(argv[1], "credentials"))
		return credentials();
	if (argc != 1 || ul9_session_main(5, extra, &fake_backend) != RC_USAGE ||
	    ul9_session_main(3, extra, &fake_backend) != RC_USAGE ||
	    valid_name("") || valid_name("-a") || valid_name("a-") || valid_name("A") ||
	    valid_name("a_b") || valid_name("01234567890123456789012345678901") ||
	    !valid_name("0123456789012345678901234567890") || !valid_name("a--2") ||
	    valid_endpoint("--help", MAC) || valid_endpoint(LISTEN, "--help"))
		return 2;
	for (i = 0; i < sizeof cases / sizeof *cases; i++) {
		pid_t pid = fork();
		int status;

		if (!pid)
			_exit(scenario(cases[i].name, cases[i].rc, cases[i].attempts, cases[i].reply));
		if (pid < 0 || waitpid(pid, &status, 0) != pid || status) {
			printf("FAIL %s\n", cases[i].name);
			bad++;
		}
	}
	printf("ul9-assist %zu cases, %d failed\n", i, bad);
	return !!bad;
}
