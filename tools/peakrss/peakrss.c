/* peakrss CMD...: runs CMD (stdout and stderr to /dev/null) and prints
 * its peak RSS in KiB and its user+system CPU seconds (wait4), from a
 * process small enough that the fork does not add to the child's peak. */
#include <fcntl.h>
#include <stdio.h>
#include <sys/resource.h>
#include <sys/wait.h>
#include <unistd.h>

int main(int argc, char **argv) {
	if (argc < 2)
		return 2;
	pid_t p = fork();
	if (p == 0) {
		int n = open("/dev/null", O_WRONLY);
		dup2(n, 1);
		dup2(n, 2);
		execvp(argv[1], argv + 1);
		_exit(127);
	}
	int st;
	struct rusage ru;
	wait4(p, &st, 0, &ru);
	printf("%ld %.4f %d\n", ru.ru_maxrss,
	       ru.ru_utime.tv_sec + ru.ru_stime.tv_sec +
		       (ru.ru_utime.tv_usec + ru.ru_stime.tv_usec) / 1e6,
	       WIFEXITED(st) ? WEXITSTATUS(st) : -1);
	return 0;
}
