from pathlib import Path
import json

import genja as genja_lib
from genja.task import TaskSuccessResult, task


EXAMPLES_DIR = Path(__file__).resolve().parents[1]
HOSTS_FILE = EXAMPLES_DIR / "inventory" / "hosts.json"


@task(name="collect_facts")
class CollectFacts:
    def start(self, task, host, context):
        return TaskSuccessResult(
            summary=f"collected facts from {host.hostname}",
            metadata={
                "hostname": host.hostname,
                "platform": host.platform,
                "facts_collected": True,
            },
        )


with HOSTS_FILE.open() as hosts_file:
    hosts = json.load(hosts_file)

genja = genja_lib.Genja.from_hosts(hosts).with_runner("serial")
results = (genja.run_task(
    CollectFacts,
    run_options=genja_lib.TaskRunOptions(max_depth=1),
)).task_results[0]

print(results.to_json(pretty=True))
