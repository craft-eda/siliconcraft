/* A loop with arithmetic and memory traffic: it fills an array from a linear congruential
   generator, copies it with words, halves and bytes, sorts it and checks the result against
   itself (the order, the sum and the xor before and after, the copies). Returns 0 on a pass. */

#define N 48

static unsigned int a[N];
static unsigned int b[N];
static unsigned char bytes[N * 4];
static unsigned short halves[N * 2];

static unsigned int seed = 12345u;

static unsigned int next(void)
{
    seed = seed * 1664525u + 1013904223u;
    return seed;
}

int main(void)
{
    unsigned int sum = 0, xr = 0;
    for (int i = 0; i < N; i++) {
        a[i] = next() >> 8;
        sum += a[i];
        xr ^= a[i];
    }

    /* Word, half word and byte copies, read back in another width. */
    for (int i = 0; i < N; i++) {
        b[i] = a[i];
        halves[2 * i] = (unsigned short)(a[i] & 0xffffu);
        halves[2 * i + 1] = (unsigned short)(a[i] >> 16);
        for (int k = 0; k < 4; k++)
            bytes[4 * i + k] = (unsigned char)(a[i] >> (8 * k));
    }
    for (int i = 0; i < N; i++) {
        unsigned int from_halves = halves[2 * i] | ((unsigned int)halves[2 * i + 1] << 16);
        unsigned int from_bytes = bytes[4 * i] | ((unsigned int)bytes[4 * i + 1] << 8) |
                                  ((unsigned int)bytes[4 * i + 2] << 16) |
                                  ((unsigned int)bytes[4 * i + 3] << 24);
        if (b[i] != a[i] || from_halves != a[i] || from_bytes != a[i])
            return 1;
    }

    /* Insertion sort. */
    for (int i = 1; i < N; i++) {
        unsigned int v = a[i];
        int j = i - 1;
        while (j >= 0 && a[j] > v) {
            a[j + 1] = a[j];
            j--;
        }
        a[j + 1] = v;
    }

    unsigned int sum2 = 0, xr2 = 0;
    for (int i = 0; i < N; i++) {
        sum2 += a[i];
        xr2 ^= a[i];
        if (i > 0 && a[i - 1] > a[i])
            return 2;
    }
    if (sum != sum2 || xr != xr2)
        return 3;

    /* A running sum with shifts, compared with the closed form. */
    unsigned int acc = 0;
    for (unsigned int i = 1; i <= 400; i++)
        acc += (i << 1) ^ (i >> 1);
    unsigned int want = 0;
    for (unsigned int i = 1; i <= 400; i++)
        want += ((i * 2u) ^ (i / 2u));
    if (acc != want)
        return 4;
    return 0;
}
