s/bind = "127.0.0.1"/bind = "0.0.0.0"/
s#serviceUrl = ""#serviceUrl = "ws://127.0.0.1:7777"#
# 0 leaves the open-file limit alone: CI runners cap it below the default
s/nofiles = 524288/nofiles = 0/
