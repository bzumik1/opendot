#define _GNU_SOURCE
#define UL9_ASSIST
#define EXIT_SETTLE_MS 10
#include <arpa/inet.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/syscall.h>

#ifdef UL9_ASSIST_TEST
#define REQUEST_MS 700
#define ACTIVE_MS 800
#define GRANT_MS 200
#else
#define REQUEST_MS 60000
#define ACTIVE_MS 150000
#define GRANT_MS 2000
#define TERM_GRACE_MS 5000
#endif

static int valid_endpoint(const char *listen, const char *mac);

static int valid_name(const char *name)
{
	size_t n = strlen(name);

	return n >= 1 && n <= 31 && name[0] != '-' && name[n - 1] != '-' &&
	       strspn(name, "abcdefghijklmnopqrstuvwxyz0123456789-") == n;
}

#ifdef UL9_ASSIST_TEST
#define main session_test_main
#include "ul9-session-test.c"
#undef main
#else
#include "ul9-session.c"
#endif

static int valid_endpoint(const char *listen, const char *mac)
{
	char host[INET6_ADDRSTRLEN];
	const char *port = strrchr(listen, ':');
	struct in6_addr addr;
	int v6 = *listen == '[', zero = 1, ones = 1;
	size_t n, i;

	if (!port || port - listen <= 2 * v6 || (v6 && port[-1] != ']'))
		return 0;
	n = (size_t)(port - listen) - 2 * v6;
	if (n >= sizeof host)
		return 0;
	memcpy(host, listen + v6, n);
	host[n] = 0;
	port++;
	if (inet_pton(v6 ? AF_INET6 : AF_INET, host, &addr) != 1 ||
	    !*port || strlen(port) > 5 || strspn(port, "0123456789") != strlen(port) ||
	    atoi(port) < 1 || atoi(port) > 65535 || strlen(mac) != 17)
		return 0;
	for (i = 0; i < 17; i++) {
		unsigned char c = mac[i];

		if (i % 3 == 2) {
			if (c != ':')
				return 0;
		} else {
			if (!isxdigit(c))
				return 0;
			zero &= c == '0';
			ones &= tolower(c) == 'f';
		}
	}
	return !zero && !ones;
}

static pid_t spawn_agent(struct session *s, int peer)
{
	char *const argv[] = { CHILD_PATH, "serve-ul9", s->listen_arg, s->mac_arg, "./api.key",
		"--button-only", ADC_NAME, "0", "/dev/input/event0",
		"/sys/bus/i2c/devices/3-0008", "--action-once-fd3", "--name", s->name_arg, NULL };
	char *const envp[] = { NULL };
	const int reset[] = { SIGHUP, SIGINT, SIGQUIT, SIGTERM, SIGCHLD, SIGPIPE };
	pid_t parent = getpid(), pid = fork();
	sigset_t none;
	size_t i;
	int fd;

	if (pid != 0)
		return pid;
	if (prctl(PR_SET_PDEATHSIG, SIGKILL) < 0 || getppid() != parent)
		_exit(127);
	for (i = 0; i < sizeof reset / sizeof reset[0]; i++)
		if (signal(reset[i], SIG_DFL) == SIG_ERR)
			_exit(127);
	sigemptyset(&none);
	if (sigprocmask(SIG_SETMASK, &none, NULL) < 0)
		_exit(127);
	fd = open("/dev/null", O_RDWR);
	if (fd < 0 || dup2(fd, 0) < 0 || dup2(fd, 1) < 0 || dup2(fd, 2) < 0 ||
	    dup2(peer, 3) < 0 || fcntl(3, F_SETFD, 0) < 0 || syscall(SYS_close_range, 4U, ~0U, 0U) < 0)
		_exit(127);
	execve(CHILD_PATH, argv, envp);
	_exit(127);
}

enum packet { INVALID, EMPTY, REQUEST, SPEAK, ENDED };

static enum packet receive_packet(int fd, pid_t pid)
{
	union { struct cmsghdr align; char data[CMSG_SPACE(sizeof(struct ucred))]; } buf;
	char byte;
	struct iovec iov = { &byte, 1 };
	struct msghdr msg = { .msg_iov = &iov, .msg_iovlen = 1,
		.msg_control = buf.data, .msg_controllen = sizeof buf.data };
	ssize_t n = recvmsg(fd, &msg, MSG_DONTWAIT | MSG_CMSG_CLOEXEC);
	struct cmsghdr *c;
	struct ucred cred;

	if (n < 0)
		return errno == EAGAIN ? EMPTY : INVALID;
	if (msg.msg_flags & (MSG_TRUNC | MSG_CTRUNC))
		return INVALID;
	c = CMSG_FIRSTHDR(&msg);
	if (!n && !c)
		return ENDED;
	if (n != 1 || !c || c->cmsg_level != SOL_SOCKET ||
	    c->cmsg_type != SCM_CREDENTIALS || c->cmsg_len != CMSG_LEN(sizeof cred) ||
	    msg.msg_controllen != CMSG_SPACE(sizeof cred))
		return INVALID;
	memcpy(&cred, CMSG_DATA(c), sizeof cred);
	if (cred.pid != pid)
		return INVALID;
	return byte == 'A' ? REQUEST : byte == 'S' ? SPEAK : INVALID;
}

static int channel_clear(struct session *s)
{
	struct pollfd fds[] = { { s->channel, POLLIN | POLLRDHUP, 0 }, { 1, 0, 0 }, { 2, 0, 0 } };

	return poll(fds, 3, 0) == 0 && !poll_stop(s) && now_ms() < s->deadline;
}

static int grant(struct session *s)
{
	long long accepted = now_ms();

	if (!channel_clear(s))
		return -1;
	s->deadline = accepted + GRANT_MS;
	if (inspect(s, 0) < 0 || kmsg_drain(s, UL9_KMSG_QUIET) < 0 ||
	    enable(s) < 0 || ready(s) < 0 || !channel_clear(s))
		return -1;
	if (send(s->channel, "R", 1, MSG_NOSIGNAL | MSG_DONTWAIT) != 1)
		return -1;
	s->deadline = accepted + ACTIVE_MS;
	return 0;
}

static int monitor_agent(struct session *s, pid_t pid)
{
	struct pollfd fds[] = { { s->sfd, POLLIN, 0 }, { 1, 0, 0 }, { 2, 0, 0 },
		{ ul9_kmsg_fd(&s->km), POLLIN, 0 }, { s->channel, POLLIN | POLLRDHUP, 0 } };
	int speak_ready = 0, failed = 0, stage = 0, status = 0;
	long long now, next, settle_until = 0;

	for (;;) {
		pid_t r;
		enum packet packet;

		if (poll(fds, 5, 0) < 0 && errno != EINTR)
			failed = 1;
		if (fds[1].revents || fds[2].revents) {
			fds[1].fd = fds[2].fd = -1;
			failed = 1;
		}
		if (fds[3].revents & (POLLERR | POLLHUP | POLLNVAL))
			kmsg_fail(s, UL9_KMSG_IO);
		if (kmsg_drain(s, s->granted ? UL9_KMSG_TRIAL : UL9_KMSG_QUIET) < 0) {
			fds[3].fd = -1;
			failed = 1;
		}
		if (poll_stop(s) || now_ms() >= s->deadline)
			failed = 1;
		r = s->be->reap(pid, &status);
		if (r < 0 && errno != EINTR) {
			say("child %d cannot be reaped: %s", (int)pid, strerror(errno));
			s->unknown = 1;
			return -1;
		}
		if (fds[4].revents & (POLLERR | POLLNVAL))
			failed = 1;
		if (r == pid) {
			if (kmsg_drain(s, s->granted ? UL9_KMSG_TRIAL : UL9_KMSG_QUIET) < 0 ||
			    failed || !s->granted || !WIFEXITED(status) || WEXITSTATUS(status))
				return -1;
			if (!speak_ready && receive_packet(s->channel, pid) != SPEAK)
				return -1;
			return receive_packet(s->channel, pid) == ENDED && !poll_stop(s) &&
			       poll(fds + 1, 2, 0) == 0 && now_ms() < s->deadline ? 0 : -1;
		}
		if (r == 0 && settle_until && now_ms() >= settle_until)
			failed = 1;
		if (!failed && fds[4].fd >= 0) {
			packet = receive_packet(s->channel, pid);
			if (packet == REQUEST && !s->granted) {
				if (grant(s) < 0)
					failed = 1;
				else
					s->granted = 1;
			} else if (packet == SPEAK && s->granted && !speak_ready) {
				speak_ready = 1;
				if (channel_clear(s))
					say("Speak now.");
			} else if (packet == ENDED && speak_ready) {
				fds[4].fd = -1;
				settle_until = now_ms() + EXIT_SETTLE_MS;
			} else if (packet != EMPTY) {
				failed = 1;
			}
		}
		now = now_ms();
		if (failed && !stage) {
			fds[4].fd = -1;
			kill(pid, SIGTERM);
			stage = 1;
			s->deadline = now + TERM_GRACE_MS;
		} else if (stage == 1 && now >= s->deadline) {
			kill(pid, SIGKILL);
			stage = 2;
			s->deadline = now + KILL_WAIT_MS;
		} else if (stage == 2 && now >= s->deadline) {
			s->unreaped = 1;
			say("child still unreaped, restore unconfirmed");
			stage = 3;
		}
		next = now + (!failed && fds[4].fd < 0 ? 1 : REAP_POLL_MS);
		if (stage != 3 && s->deadline < next)
			next = s->deadline;
		if (poll(fds, 5, next > now ? (int)(next - now) : 0) < 0 && errno != EINTR)
			failed = 1;
	}
}

static int run_child(struct session *s)
{
	int pair[2], one = 1, rc = -1;
	pid_t pid;

	if (socketpair(AF_UNIX, SOCK_SEQPACKET | SOCK_CLOEXEC, 0, pair) < 0)
		return -1;
	s->channel = pair[0];
	if (!setsockopt(pair[0], SOL_SOCKET, SO_PASSCRED, &one, sizeof one) && channel_clear(s)) {
		pid = spawn_agent(s, pair[1]);
		close(pair[1]);
		if (pid > 0)
			rc = monitor_agent(s, pid);
	} else {
		close(pair[1]);
	}
	close(pair[0]);
	return rc;
}
