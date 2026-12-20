#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <sys/ioctl.h>
#include <mtd/ubi-user.h>
#include <unistd.h>

static int matches(const char *path, const char *expected)
{
    char buf[256];
    int fd = open(path, O_RDONLY);
    if (fd < 0)
        return 0;
    ssize_t n = read(fd, buf, sizeof(buf));
    close(fd);
    return n == (ssize_t)strlen(expected) && !memcmp(buf, expected, n);
}

int main(void)
{
    if (getppid() != 1 || access("/improv-lab", F_OK) ||
        !matches("/proc/cmdline", "console=ttyAMA0 loglevel=4 panic=-1 opendot.improv=1 dummy.numdummies=0 mtdram.total_size=16384 ubi.mtd=0\n") ||
        !matches("/sys/class/mtd/mtd0/name", "mtdram test device\n") ||
        !matches("/sys/class/mtd/mtd0/size", "16777216\n") ||
        !matches("/sys/class/ubi/ubi0/mtd_num", "0\n") ||
        !matches("/sys/class/ubi/ubi0/volumes_count", "0\n"))
        return 1;
    struct ubi_mkvol_req req = {
        .vol_id = 0, .alignment = 1, .bytes = 8 * 1024 * 1024,
        .vol_type = UBI_DYNAMIC_VOLUME, .name_len = 8, .name = "userdata"
    };
    int fd = open("/dev/ubi0", O_RDWR | O_CLOEXEC);
    if (fd < 0 || ioctl(fd, UBI_IOCMKVOL, &req))
        return 1;
    return close(fd) != 0;
}
