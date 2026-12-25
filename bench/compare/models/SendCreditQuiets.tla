-------------------------- MODULE SendCreditQuiets --------------------------
\* SendCredit with the liveness property klaw checks. Its own configs have none: `Progress`
\* is an action property, which implies this one without TLC searching for a cycle.
EXTENDS SendCredit

\* `WF_vars(System)`, asking the spec's own `Enabled` whether a step is enabled, which `Guarded`
\* says is `ENABLED System`. Every such step changes `v`, as `Progress` ranks it. TLC computes
\* `ENABLED` by trying every step, which made this check many times slower.
Fair == []<>~Enabled \/ []<><<System>>_vars

LiveSpec == Init /\ [][Next]_vars /\ Fair

\* Every fair behavior ends quiet.
Quiets == <>Quiet
=============================================================================
