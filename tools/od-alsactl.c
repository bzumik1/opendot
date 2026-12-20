// SPDX-License-Identifier: GPL-2.0-only
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <unistd.h>
#include <sound/asound.h>

#ifdef OD_READ_ONLY
static const char *const readable[] = {
	"Digital Volume",
	"Speaker Volume",
	"Safe Mode Switch",
	"Ramp Up Switch",
	"Ramp Down Switch",
	"O04 I40 Switch",
	"O05 I41 Switch",
};

static const char *device(void)
{
	return "/dev/snd/controlC0";
}

static int usage(void)
{
	fprintf(stderr, "usage: od-alsactl-ro get NAME\n");
	return 2;
}

static int is_readable(const char *name)
{
	size_t i;

	for (i = 0; i < sizeof(readable) / sizeof(readable[0]); i++)
		if (!strcmp(name, readable[i]))
			return 1;
	return 0;
}
#else
static const char *device(void)
{
	const char *path = getenv("OD_ALSA_CTL");

	return path && *path ? path : "/dev/snd/controlC0";
}

static int usage(void)
{
	fprintf(stderr, "usage: od-alsactl list | get NAME | put NAME VALUE\n");
	return 2;
}
#endif

static int open_ctl(int flags)
{
	int fd = open(device(), flags | O_CLOEXEC);

	if (fd < 0)
		fprintf(stderr, "od-alsactl: %s: %s\n", device(), strerror(errno));
	return fd;
}

static int find(int fd, const char *name, struct snd_ctl_elem_info *info)
{
	memset(info, 0, sizeof(*info));
	if (strlen(name) >= sizeof(info->id.name)) {
		fprintf(stderr, "od-alsactl: name too long: %s\n", name);
		return -1;
	}
	info->id.iface = SNDRV_CTL_ELEM_IFACE_MIXER;
	memcpy(info->id.name, name, strlen(name) + 1);
	if (ioctl(fd, SNDRV_CTL_IOCTL_ELEM_INFO, info) < 0) {
		fprintf(stderr, "od-alsactl: %s: %s\n", name, strerror(errno));
		return -1;
	}
	if (info->type != SNDRV_CTL_ELEM_TYPE_INTEGER &&
	    info->type != SNDRV_CTL_ELEM_TYPE_BOOLEAN) {
		fprintf(stderr, "od-alsactl: %s: not an integer or boolean control\n", name);
		return -1;
	}
	if (!info->count || info->count > 128) {
		fprintf(stderr, "od-alsactl: %s: %u values\n", name, info->count);
		return -1;
	}
	return 0;
}

#ifndef OD_READ_ONLY
static int list(int fd)
{
	struct snd_ctl_elem_list elems;
	struct snd_ctl_elem_id *ids;
	unsigned int i;

	memset(&elems, 0, sizeof(elems));
	if (ioctl(fd, SNDRV_CTL_IOCTL_ELEM_LIST, &elems) < 0) {
		fprintf(stderr, "od-alsactl: list: %s\n", strerror(errno));
		return 1;
	}
	ids = calloc(elems.count ? elems.count : 1, sizeof(*ids));
	if (!ids) {
		fprintf(stderr, "od-alsactl: list: out of memory\n");
		return 1;
	}
	elems.space = elems.count;
	elems.pids = ids;
	if (ioctl(fd, SNDRV_CTL_IOCTL_ELEM_LIST, &elems) < 0) {
		fprintf(stderr, "od-alsactl: list: %s\n", strerror(errno));
		free(ids);
		return 1;
	}
	for (i = 0; i < elems.used; i++)
		printf("%u %s\n", ids[i].numid, (const char *)ids[i].name);
	free(ids);
	return 0;
}
#endif

static int get(int fd, const char *name)
{
	struct snd_ctl_elem_info info;
	struct snd_ctl_elem_value value;
	unsigned int i;

	if (find(fd, name, &info))
		return 1;
#ifdef OD_READ_ONLY
	int volume = !strcmp(name, "Digital Volume") || !strcmp(name, "Speaker Volume");
	if (info.type != (volume ? SNDRV_CTL_ELEM_TYPE_INTEGER : SNDRV_CTL_ELEM_TYPE_BOOLEAN) ||
	    info.count != 1 || !(info.access & SNDRV_CTL_ELEM_ACCESS_READ) ||
	    (info.access & SNDRV_CTL_ELEM_ACCESS_INACTIVE) ||
	    info.value.integer.min != 0 ||
	    info.value.integer.max != (!strcmp(name, "Digital Volume") ? 67 : 1)) {
		fprintf(stderr, "od-alsactl-ro: unexpected control profile for %s\n", name);
		return 1;
	}
#endif
	memset(&value, 0, sizeof(value));
	value.id = info.id;
	if (ioctl(fd, SNDRV_CTL_IOCTL_ELEM_READ, &value) < 0) {
		fprintf(stderr, "od-alsactl: %s: %s\n", name, strerror(errno));
		return 1;
	}
	printf("%s min=%ld max=%ld values=", name, info.value.integer.min,
	       info.value.integer.max);
	for (i = 0; i < info.count; i++)
		printf("%s%ld", i ? "," : "", value.value.integer.value[i]);
	printf("\n");
	return 0;
}

#ifndef OD_READ_ONLY
static int put(int fd, const char *name, long n)
{
	struct snd_ctl_elem_info info;
	struct snd_ctl_elem_value value;
	unsigned int i;

	if (find(fd, name, &info))
		return 1;
	memset(&value, 0, sizeof(value));
	value.id = info.id;
	for (i = 0; i < info.count; i++)
		value.value.integer.value[i] = n;
	if (ioctl(fd, SNDRV_CTL_IOCTL_ELEM_WRITE, &value) < 0) {
		printf("%s rejected %ld: %s\n", name, n, strerror(errno));
		return 1;
	}
	printf("%s accepted %ld\n", name, n);
	return 0;
}

static int parse(const char *arg, long *n)
{
	char *end;

	errno = 0;
	*n = strtol(arg, &end, 10);
	if (errno || end == arg || *end) {
		fprintf(stderr, "od-alsactl: not a number: %s\n", arg);
		return -1;
	}
	return 0;
}
#endif

#ifdef OD_READ_ONLY
int main(int argc, char **argv)
{
	int fd, ret;

	if (argc != 3 || strcmp(argv[1], "get"))
		return usage();
	if (!is_readable(argv[2])) {
		fprintf(stderr, "od-alsactl-ro: not a Session A control: %s\n", argv[2]);
		return 2;
	}

	fd = open_ctl(O_RDONLY);
	if (fd < 0)
		return 1;
	ret = get(fd, argv[2]);
	close(fd);
	return ret;
}
#else
int main(int argc, char **argv)
{
	long n = 0;
	int fd, ret;

	if (!((argc == 2 && !strcmp(argv[1], "list")) ||
	      (argc == 3 && !strcmp(argv[1], "get")) ||
	      (argc == 4 && !strcmp(argv[1], "put"))))
		return usage();
	if (argc == 4 && parse(argv[3], &n))
		return 2;

	fd = open_ctl(argc == 4 ? O_RDWR : O_RDONLY);
	if (fd < 0)
		return 1;
	if (argc == 2)
		ret = list(fd);
	else if (argc == 3)
		ret = get(fd, argv[2]);
	else
		ret = put(fd, argv[2], n);
	close(fd);
	return ret;
}
#endif
