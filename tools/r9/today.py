import re, sys
text = open(sys.argv[1]).read()
parts = re.split(r'(?m)^(?=#\[test\]\n)', text)
kept = [parts[0]] + [part for part in parts[1:] if '.keep(' not in part and '.filled(' not in part]
open(sys.argv[1], 'w').write(''.join(kept))
