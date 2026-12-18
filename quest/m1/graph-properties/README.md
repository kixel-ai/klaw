# Graph properties without fairness

## Goal

Extend `klaw` with state-graph properties that need no `Fair` implementation — branching-time recoverability, step-bounded deadlines, and zero-blowup past-time history rules — while letting `Fair` machines check them in the same graph pass as `live`.
