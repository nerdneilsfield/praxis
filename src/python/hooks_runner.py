# The hook runner of Praxis. The host starts a fresh python3 for one event,
# puts the event in EVENT, the hook files in FILES and the path of the result
# file in RESULT, and runs this script. In every file it calls the function
# named after the event, then writes what each returned to RESULT.
#
# Around an execution the script runs in one of the session's interpreters:
# `praxis` is in its globals and can call the host. At the end of a turn it
# runs in a plain python3, and `praxis` is None there.

import asyncio
import importlib.util
import inspect
import json
import traceback

praxis = globals().get("praxis")
loop = asyncio.new_event_loop()

results = []
for index, path in enumerate(FILES):
    entry = {"file": path, "value": None, "error": None}
    try:
        spec = importlib.util.spec_from_file_location("praxis_hook_%d" % index, path)
        module = importlib.util.module_from_spec(spec)
        module.praxis = praxis
        spec.loader.exec_module(module)
        function = getattr(module, EVENT["event"], None)
        if function is not None:
            value = function(EVENT)
            if inspect.isawaitable(value):
                value = loop.run_until_complete(value)
            try:
                json.dumps(value)
            except (TypeError, ValueError):
                entry["error"] = "the hook returned %r, which JSON cannot carry" % (value,)
            else:
                entry["value"] = value
    except BaseException:
        entry["error"] = traceback.format_exc()
    results.append(entry)

with open(RESULT, "w") as output:
    json.dump(results, output)
