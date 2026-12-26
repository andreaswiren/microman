/*
 * A TPM 2.0 for one VM, around libtpms.
 *
 * It talks only through standard input and output, with the program that
 * started it. That one keeps what the TPM remembers: it hands it over at the
 * start and gets each change, before the VM hears that a command is done.
 *
 * A message is a letter, a length (4 bytes, highest first) and that many bytes.
 *
 *   in   S state      what it remembers; nothing for a new TPM
 *        I            power on, or reset
 *        X            power off
 *        B size       the size of commands; 0 only asks
 *        C locality+command
 *        E            has a trusted start been made?
 *        R locality   forget that
 *   out  W state      to be kept. The answer is K once it is on the disk
 *        A result+data
 */
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#ifdef _WIN32
#include <fcntl.h>
#include <io.h>
#endif

#include <libtpms/tpm_library.h>
#include <libtpms/tpm_error.h>
#include <libtpms/tpm_memory.h>
#include <libtpms/tpm_nvfilename.h>
#include <libtpms/tpm_tis.h>

#define MOST (4u << 20)

static struct { unsigned char *data; uint32_t size; } kept;
static uint8_t locality;
static int on;

static uint32_t number(const unsigned char *b)
{
    return (uint32_t)b[0] << 24 | (uint32_t)b[1] << 16 | (uint32_t)b[2] << 8 | b[3];
}

static void put(unsigned char *b, uint32_t n)
{
    b[0] = n >> 24, b[1] = n >> 16, b[2] = n >> 8, b[3] = n;
}

static void say(char kind, const unsigned char *a, uint32_t alen, const unsigned char *b, uint32_t blen)
{
    unsigned char head[5] = { kind };
    put(head + 1, alen + blen);
    if (fwrite(head, 1, 5, stdout) != 5 || fwrite(a, 1, alen, stdout) != alen ||
        fwrite(b, 1, blen, stdout) != blen || fflush(stdout)) {
        exit(1);
    }
}

/* NULL: nobody is there any more. */
static unsigned char *hear(char *kind, uint32_t *size)
{
    unsigned char head[5], *data;
    if (fread(head, 1, 5, stdin) != 5) {
        return NULL;
    }
    *kind = head[0];
    *size = number(head + 1);
    if (*size > MOST || !(data = malloc(*size + 1))) {
        return NULL;
    }
    if (fread(data, 1, *size, stdin) != *size) {
        free(data);
        return NULL;
    }
    return data;
}

static void answer(uint32_t result, const unsigned char *data, uint32_t size)
{
    unsigned char r[4];
    put(r, result);
    say('A', r, 4, data, size);
}

static TPM_RESULT none(void)
{
    return TPM_SUCCESS;
}

static TPM_RESULT load(unsigned char **data, uint32_t *length, uint32_t tpm, const char *name)
{
    (void)tpm;
    int whole = !strcmp(name, TPM_PERMANENT_ALL_NAME);
    unsigned char *from = whole ? kept.data : NULL;
    if (!from) {
        return TPM_RETRY; /* there is none */
    }
    if (TPM_Malloc(data, kept.size) != TPM_SUCCESS) {
        return TPM_FAIL;
    }
    memcpy(*data, from, *length = kept.size);
    return TPM_SUCCESS;
}

static TPM_RESULT store(const unsigned char *data, uint32_t length, uint32_t tpm, const char *name)
{
    (void)tpm;
    unsigned char *copy, *got;
    char kind = 0;
    uint32_t size;
    if (strcmp(name, TPM_PERMANENT_ALL_NAME)) {
        return TPM_SUCCESS; /* only for sleeping, which our VMs do not */
    }
    if (length > MOST || !(copy = malloc(length))) {
        return TPM_FAIL;
    }
    memcpy(copy, data, length);
    free(kept.data);
    kept.data = copy;
    kept.size = length;
    say('W', data, length, NULL, 0);
    if (!(got = hear(&kind, &size))) {
        exit(1);
    }
    free(got);
    return kind == 'K' ? TPM_SUCCESS : TPM_FAIL;
}

static TPM_RESULT forget(uint32_t tpm, const char *name, TPM_BOOL must)
{
    (void)tpm, (void)name, (void)must;
    return TPM_SUCCESS;
}

static TPM_RESULT where(TPM_MODIFIER_INDICATOR *l, uint32_t tpm)
{
    (void)tpm;
    *l = locality;
    return TPM_SUCCESS;
}

static TPM_RESULT present(TPM_BOOL *p, uint32_t tpm)
{
    (void)tpm;
    *p = 0;
    return TPM_SUCCESS;
}

static void off(void)
{
    if (on) {
        TPMLIB_Terminate();
    }
    on = 0;
}

int main(void)
{
    struct libtpms_callbacks calls = {
        .sizeOfStruct = sizeof calls,
        .tpm_nvram_init = none,
        .tpm_nvram_loaddata = load,
        .tpm_nvram_storedata = store,
        .tpm_nvram_deletename = forget,
        .tpm_io_init = none,
        .tpm_io_getlocality = where,
        .tpm_io_getphysicalpresence = present,
    };
    unsigned char *m, *out = NULL;
    uint32_t size, room = 0;
    char kind;

#ifdef _WIN32
    _setmode(_fileno(stdin), _O_BINARY);
    _setmode(_fileno(stdout), _O_BINARY);
#endif
    if (TPMLIB_ChooseTPMVersion(TPMLIB_TPM_VERSION_2) != TPM_SUCCESS || TPMLIB_RegisterCallbacks(&calls) != TPM_SUCCESS) {
        fputs("the TPM library did not start\n", stderr);
        return 1;
    }
    while ((m = hear(&kind, &size))) {
        uint32_t got = 0;
        TPM_RESULT r = TPM_FAIL;
        TPM_BOOL bit = 0;
        switch (kind) {
        case 'S':
            if (!on) {
                free(kept.data);
                kept.data = NULL;
                if ((kept.size = size)) {
                    kept.data = m;
                    m = NULL;
                } else {
                    TPMLIB_SetProfile("{\"Name\":\"default-v1\"}");
                }
                r = TPM_SUCCESS;
            }
            answer(r, NULL, 0);
            break;
        case 'I':
            off();
            r = TPMLIB_MainInit();
            on = r == TPM_SUCCESS;
            answer(r, NULL, 0);
            break;
        case 'X':
            off();
            answer(TPM_SUCCESS, NULL, 0);
            break;
        case 'B': {
            uint32_t least = 0, most = 0;
            unsigned char sizes[12];
            if (size != 4) {
                answer(TPM_FAIL, NULL, 0);
                break;
            }
            put(sizes, TPMLIB_SetBufferSize(number(m), &least, &most));
            put(sizes + 4, least);
            put(sizes + 8, most);
            answer(TPM_SUCCESS, sizes, 12);
            break;
        }
        case 'C':
            if (on && size > 1) {
                locality = m[0];
                r = TPMLIB_Process(&out, &got, &room, m + 1, size - 1);
            }
            answer(r, out, r == TPM_SUCCESS ? got : 0);
            break;
        case 'E':
            r = on ? TPM_IO_TpmEstablished_Get(&bit) : TPM_SUCCESS;
            answer(r, (unsigned char[]) { bit != 0 }, 1);
            break;
        case 'R':
            if (on && size == 1) {
                locality = m[0];
                r = TPM_IO_TpmEstablished_Reset();
            }
            answer(r, NULL, 0);
            break;
        default:
            answer(TPM_FAIL, NULL, 0);
        }
        free(m);
    }
    off();
    return 0;
}
