#include <errno.h>
#include <fcntl.h>
#include <linux/uinput.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/file.h>
#include <sys/wait.h>
#include <unistd.h>

static void check(int ok)
{
    if (!ok) {
        perror("button lab");
        exit(1);
    }
}

static pid_t start(void)
{
    pid_t pid = fork();
    check(pid >= 0);
    if (!pid) {
        execl("/usr/bin/opendot-improv", "opendot-improv", NULL);
        _exit(127);
    }
    return pid;
}

static void ended(pid_t pid, int code)
{
    int status;
    check(waitpid(pid, &status, 0) == pid && WIFEXITED(status) && WEXITSTATUS(status) == code);
}

static void ready(pid_t pid)
{
    for (int i = 0; i < 100; ++i) {
        usleep(20000);
        check(waitpid(pid, NULL, WNOHANG) == 0);
        int fd = open("/dev/input/event0", O_RDONLY | O_CLOEXEC | O_NONBLOCK);
        if (fd < 0)
            continue;
        int taken = flock(fd, LOCK_EX | LOCK_NB) < 0 && errno == EWOULDBLOCK;
        close(fd);
        if (taken)
            return;
    }
    check(0);
}

static void action(int fd, int value)
{
    struct input_event events[] = {
        { .type = EV_KEY, .code = KEY_HELP, .value = value },
        { .type = EV_SYN, .code = SYN_REPORT }
    };
    check(write(fd, events, sizeof(events)) == sizeof(events));
}

int main(void)
{
    char name[64] = {0};
    int mtd = open("/sys/class/mtd/mtd0/name", O_RDONLY | O_CLOEXEC);
    check(getppid() == 1 && !access("/improv-lab", F_OK) && mtd >= 0 &&
          read(mtd, name, sizeof(name)) == 19 && !strcmp(name, "mtdram test device\n"));
    close(mtd);
    alarm(16);
    int fd = open("/dev/uinput", O_WRONLY | O_NONBLOCK | O_CLOEXEC);
    check(fd >= 0);
    int codes[] = { KEY_HELP, KEY_VOLUMEUP, KEY_VOLUMEDOWN, KEY_MUTE };
    check(!ioctl(fd, UI_SET_EVBIT, EV_KEY));
    for (unsigned i = 0; i < sizeof(codes) / sizeof(*codes); ++i)
        check(!ioctl(fd, UI_SET_KEYBIT, codes[i]));
    check(!ioctl(fd, UI_SET_EVBIT, EV_SW));
    check(!ioctl(fd, UI_SET_SWBIT, SW_MUTE_DEVICE));
    check(!ioctl(fd, UI_SET_PHYS, "gpio-keys/input0"));
    struct uinput_setup setup = {
        .id = { BUS_HOST, 1, 1, 0x100 }, .name = "gpio-keys"
    };
    check(!ioctl(fd, UI_DEV_SETUP, &setup));
    check(!ioctl(fd, UI_DEV_CREATE));
    check(system("/managed") == 0);
    pid_t pid = start();
    ready(pid);
    ended(start(), 1);
    action(fd, 1);
    usleep(50000);
    action(fd, 0);
    usleep(200000);
    action(fd, 1);
    usleep(5200000);
    action(fd, 0);
    usleep(400000);
    check(!kill(pid, SIGTERM));
    ended(pid, 0);
    pid = start();
    ready(pid);
    check(!ioctl(fd, UI_DEV_DESTROY));
    ended(pid, 1);
    close(fd);
    return 0;
}
