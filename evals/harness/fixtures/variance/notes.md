# Notes on floating-point arithmetic

A double-precision number carries about 16 significant decimal digits.

When two numbers that agree in most of their leading digits are subtracted,
the leading digits cancel and the result keeps only the few digits that differed.
Any rounding error already present in the inputs is then as large as the result itself.

The textbook identity Var(X) = E[X²] − (E[X])² is exact in real arithmetic,
but it computes the variance as the difference of two large quantities.

A one-pass alternative keeps a running mean and a running sum of squared
deviations from that mean, updating both as each new value arrives, so it
never forms the large intermediate quantities.
