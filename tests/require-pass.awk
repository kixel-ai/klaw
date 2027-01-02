# libtest exits successfully even when the filter matches nothing or only ignored tests.
BEGIN { if (check_names) count = split(filter, names) }
{ print }
$1 == "test" && $NF == "ok" {
    for (i = 1; i <= count; i++)
        if (index($2, names[i]) == 1) found[i] = 1
}
/^test result: ok\. [1-9][0-9]* passed;/ { passed = 1 }
END {
    for (i = 1; i <= count; i++) {
        if (!found[i]) {
            print "No passing test for " names[i] > "/dev/stderr"
            exit 1
        }
    }
    if (!passed) {
        print "No passing test result for filter " filter > "/dev/stderr"
        exit 1
    }
}
