// SPDX-License-Identifier: AGPL-3.0-only
// Counts user instructions of one thread between two SIGSTOPs by single-stepping it.
// Used where neither Valgrind nor hardware counters are available. Prints the count.

#define _GNU_SOURCE
#include <sched.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/personality.h>
#include <sys/ptrace.h>
#include <sys/wait.h>
#include <unistd.h>

static int next_stop(pid_t child, enum __ptrace_request how, int signal) {
    int status;
    if (ptrace(how, child, NULL, (void *)(long)signal) || waitpid(child, &status, 0) != child) {
        perror("ptrace");
        exit(2);
    }
    if (!WIFSTOPPED(status)) {
        fprintf(stderr, "the scenario ended before its measured region\n");
        exit(2);
    }
    return WSTOPSIG(status);
}

int main(int argc, char **argv) {
    if (argc < 2) {
        fprintf(stderr, "usage: step PROGRAM [ARGUMENT...]\n");
        return 2;
    }
    // Each step switches between the two processes, which is several times faster on one CPU.
    cpu_set_t here;
    CPU_ZERO(&here);
    CPU_SET(sched_getcpu(), &here);
    sched_setaffinity(0, sizeof here, &here);
    pid_t child = fork();
    if (child == 0) {
        personality(ADDR_NO_RANDOMIZE);
        ptrace(PTRACE_TRACEME, 0, NULL, NULL);
        execv(argv[1], argv + 1);
        perror(argv[1]);
        _exit(127);
    }
    int status;
    if (child < 0 || waitpid(child, &status, 0) != child || !WIFSTOPPED(status)) return 2;
    int signal = 0;
    while ((signal = next_stop(child, PTRACE_CONT, signal)) != SIGSTOP) {
        if (signal == SIGTRAP) signal = 0;
    }
    unsigned long long count = 0;
    while ((signal = next_stop(child, PTRACE_SINGLESTEP, 0)) == SIGTRAP) count++;
    if (signal != SIGSTOP) {
        fprintf(stderr, "signal %d interrupted the measured region\n", signal);
        return 2;
    }
    if (ptrace(PTRACE_CONT, child, NULL, NULL) || waitpid(child, &status, 0) != child) return 2;
    if (!WIFEXITED(status) || WEXITSTATUS(status)) return 2;
    printf("%llu\n", count);
    return 0;
}
