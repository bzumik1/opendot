from datetime import timedelta

DOMAIN = "opendot_ota"
SOCKET = ("opendot_ota", "control.sock")
EVIDENCE = ("simulated", "device")

IDLE_INTERVAL = timedelta(seconds=10)
JOB_INTERVAL = timedelta(seconds=1)
SILENCE_NOTICE = 60

ANSWER_TIMEOUT = 5
ANSWER_LIMIT = 1024 * 1024
SEND_ATTEMPTS = 5
SEND_PAUSE = 1
JOB_PAUSE = 0.5
JOB_LIMIT = 900
UBOOT_JOB_LIMIT = 5700
SILENCE_LIMIT = 30
