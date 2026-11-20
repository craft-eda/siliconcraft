/* A multiply and divide mix. For pseudo random operands it checks the product against a shift
   and add product, the high half of the signed and unsigned products against a product made of
   16-bit parts, and the quotient and remainder against `q * d + r == n` and `r < d`. Returns 0
   on a pass. */

static unsigned int seed = 2463534242u;

static unsigned int next(void)
{
    seed ^= seed << 13;
    seed ^= seed >> 17;
    seed ^= seed << 5;
    return seed;
}

static unsigned int shift_add(unsigned int x, unsigned int y)
{
    unsigned int r = 0;
    while (y) {
        if (y & 1u)
            r += x;
        x <<= 1;
        y >>= 1;
    }
    return r;
}

/* The high 32 bits of the unsigned product from 16-bit parts. */
static unsigned int mulhu_parts(unsigned int x, unsigned int y)
{
    unsigned int xl = x & 0xffffu, xh = x >> 16, yl = y & 0xffffu, yh = y >> 16;
    unsigned int ll = xl * yl, lh = xl * yh, hl = xh * yl, hh = xh * yh;
    unsigned int mid = (ll >> 16) + (lh & 0xffffu) + (hl & 0xffffu);
    return hh + (lh >> 16) + (hl >> 16) + (mid >> 16);
}

int main(void)
{
    for (int i = 0; i < 40; i++) {
        unsigned int x = next(), y = next();
        if (x * y != shift_add(x, y))
            return 1;
        unsigned int hi = (unsigned int)(((unsigned long long)x * y) >> 32);
        if (hi != mulhu_parts(x, y))
            return 2;
        /* The signed high half from the unsigned one. */
        int sx = (int)x, sy = (int)y;
        unsigned int shi = (unsigned int)(((long long)sx * sy) >> 32);
        unsigned int want = hi - (sx < 0 ? y : 0u) - (sy < 0 ? x : 0u);
        if (shi != want)
            return 3;
    }
    for (int i = 0; i < 60; i++) {
        unsigned int n = next(), d = next() >> (next() & 15u);
        if (d == 0)
            d = 1;
        unsigned int q = n / d, r = n % d;
        if (q * d + r != n || r >= d)
            return 4;
        int sn = (int)n, sd = (int)(d | 1u);
        int sq = sn / sd, sr = sn % sd;
        if (sq * sd + sr != sn)
            return 5;
    }
    /* A division by zero gives all ones and the dividend as the remainder (RISC-V). */
    volatile unsigned int zero = 0, nine = 9;
    if (nine / zero != 0xffffffffu || nine % zero != 9u)
        return 6;
    return 0;
}
