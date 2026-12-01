FROM python:3.13-slim
WORKDIR /app
# Free large buffers straight back to the OS. Otherwise glibc raises its mmap
# threshold after the first big feed, later feed-sized buffers come from per-thread
# arenas, and freed arena memory piles up across workers until the machine OOMs.
ENV MALLOC_MMAP_THRESHOLD_=131072
COPY requirements.txt .
RUN pip install --no-cache-dir -r requirements.txt
COPY updater.py .
USER 65534:65534
CMD ["python", "-u", "updater.py"]
