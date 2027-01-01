# libtest exits successfully even when the filter matches nothing or only ignored tests.
{ print }
/^test result: ok\. [1-9][0-9]* passed;/ { passed = 1 }
END {
    if (!passed) {
        print "No passing test result for filter " filter > "/dev/stderr"
        exit 1
    }
}
