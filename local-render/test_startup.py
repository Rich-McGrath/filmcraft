"""Isolated Premiere startup checks. No desktop processes are launched."""
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch
import render_pp as worker

with TemporaryDirectory() as tmp:
    worker.home=Path(tmp)
    worker.queue=worker.home/'Wave12'
    worker.queue.mkdir()
    (worker.queue/'connected.txt').write_text('FilmCraft Render 1.1.0')
    job=worker.queue/'job-check'
    job.mkdir()
    def acknowledge():
        assert (job/'wake.txt').is_file()
        (job/'awake.txt').write_text('FilmCraft Render 1.1.0')
    with patch.object(worker.time,'sleep'), patch.object(worker,'launch',side_effect=acknowledge) as launch:
        worker.connect(job)
        launch.assert_called_once()
    assert not (job/'wake.txt').exists()
    job=worker.queue/'job-another'
    job.mkdir()
    with patch.object(worker.time,'sleep',side_effect=lambda _:acknowledge()),patch.object(worker,'launch') as launch:
        worker.connect(job)
        launch.assert_not_called()
    assert not (job/'wake.txt').exists()
    job=worker.queue/'job-timeout'
    job.mkdir()
    with patch.object(worker.time,'sleep'),patch.object(worker,'launch') as launch:
        try:worker.connect(job)
        except TimeoutError:pass
        else:raise AssertionError('A stale connection record must not pass.')
        launch.assert_called_once()
    assert not (job/'wake.txt').exists()
    with patch.object(worker.subprocess,'Popen') as start:
        try:worker.launch()
        except ValueError:pass
        else:raise AssertionError('A missing project must not trigger Premiere.')
        start.assert_not_called()
print('PASS cold launch, warm reuse, stale handshake timeout and missing project')
