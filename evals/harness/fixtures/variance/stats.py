"""Summary statistics for sensor channels."""


def mean(xs):
    return sum(xs) / len(xs)


def variance(xs):
    """Population variance of xs."""
    n = len(xs)
    m = sum(xs) / n
    mean_sq = sum(x * x for x in xs) / n
    return mean_sq - m * m


if __name__ == "__main__":
    # Altitude readings in millimetres above the reference ellipsoid.
    altitude = [100_000_000.9, 100_000_000.8, 100_000_000.5, 100_000_000.6]
    print("mean     =", mean(altitude))
    print("variance =", variance(altitude))
