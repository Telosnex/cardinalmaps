import gzip
import hashlib
import heapq
import importlib
import ssl
import time
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from threading import BoundedSemaphore, Event, Thread
from unittest.mock import Mock, patch

from botocore.awsrequest import AWSResponse
from botocore.config import Config
from google.transit import gtfs_realtime_pb2

import updater


def feed_message(entities=1, timestamp=None, alerts=False):
    message = gtfs_realtime_pb2.FeedMessage()
    message.header.gtfs_realtime_version = '2.0'
    if timestamp is not None:
        message.header.timestamp = timestamp
    for i in range(entities):
        entity = message.entity.add(id=str(i))
        if alerts:
            entity.alert.header_text.translation.add(text='closed')
        else:
            entity.trip_update.trip.trip_id = 't'
    return message.SerializeToString()


def refresh_tigris(s3, http, url, validators, due_at, withdrawn=False):
    return updater.refresh({'tigris': updater.Tigris(s3)}, http, url, validators, due_at,
                           frozenset({'tigris'}) if withdrawn else frozenset())


class UpdaterTests(unittest.TestCase):
    def test_http_connection_reuse_gzip_and_cross_origin_redirect(self):
        body = gzip.compress(b'valid protobuf bytes')
        observed = []

        class Handler(BaseHTTPRequestHandler):
            protocol_version = 'HTTP/1.1'

            def do_GET(self):
                observed.append((self.client_address[1], self.path,
                                 self.headers.get('Authorization')))
                if self.path == '/redirect':
                    self.send_response(302)
                    self.send_header('Location', f'http://localhost:{self.server.server_port}/feed')
                    self.send_header('Content-Length', '0')
                    self.end_headers()
                    return
                self.send_response(200)
                self.send_header('Content-Encoding', 'gzip')
                self.send_header('Content-Length', str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def log_message(self, *args):
                pass

        with ThreadingHTTPServer(('127.0.0.1', 0), Handler) as server:
            thread = Thread(target=server.serve_forever, daemon=True)
            thread.start()
            origin = f'http://127.0.0.1:{server.server_port}'
            try:
                with updater.upstream_pool() as http:
                    for _ in range(2):
                        with updater.get(http, f'{origin}/feed', 5) as response:
                            self.assertEqual(b''.join(response.stream(4)), b'valid protobuf bytes')
                    self.assertEqual(observed[0][0], observed[1][0])
                    with updater.get(http, origin.replace('http://', 'http://user:pw@') + '/redirect', 5) as response:
                        self.assertEqual(response.data, b'valid protobuf bytes')
                self.assertEqual(observed[2][2], 'Basic dXNlcjpwdw==')
                self.assertIsNone(observed[3][2])
            finally:
                server.shutdown()
                thread.join()

    def test_upstream_pool_reuses_tls_context_and_pools_across_origins(self):
        with updater.upstream_pool() as http:
            first = http.connection_from_url('https://example.org/a')
            for i in range(201):
                http.connection_from_url(f'https://origin-{i}.example.org/feed')
            self.assertIs(first, http.connection_from_url('https://example.org/b'))
            context = http.connection_pool_kw['ssl_context']
            self.assertIs(first.conn_kw['ssl_context'], context)
            self.assertEqual(context.verify_mode, ssl.CERT_REQUIRED)
            self.assertTrue(context.check_hostname)

    def test_basic_auth_is_request_local_and_not_in_the_pool_url(self):
        http = self.http(b'')
        with updater.get(http, 'https://user:p%40ss@example.org/a?key=secret', 5):
            pass
        args, kwargs = http.request.call_args
        self.assertEqual(args, ('GET', 'https://example.org/a?key=secret'))
        self.assertEqual(kwargs['headers']['authorization'], 'Basic dXNlcjpwQHNz')
        self.assertNotIn('authorization', http.headers)
        with updater.get(http, 'https://example.org/b', 5):
            pass
        self.assertIsNone(http.request.call_args.kwargs['headers'])

    def test_non_200_and_partial_responses_are_closed_and_released(self):
        for status in (206, 404, 503):
            http = self.http(b'', status=status)
            with self.assertRaises(updater.HTTPStatusError) as caught:
                with updater.get(http, 'https://example.org/a', 5):
                    self.fail('unexpected successful response')
            self.assertEqual(caught.exception.status, status)
            http.request.return_value.close.assert_called_once()
            http.request.return_value.release_conn.assert_called_once()
    def test_connection_pool_matches_worker_count(self):
        with patch.object(updater, 'WORKERS', 23), \
                patch.object(updater.boto3, 'client') as client, \
                patch.object(updater, 'run'):
            updater.main()
        self.assertEqual(client.call_args.kwargs['config'].max_pool_connections, 23)

    def test_interval_must_be_at_least_a_minute(self):
        for interval, allowed in ((59, False), (0, False), (-1, False), (60, True), (120, True)):
            with patch.object(updater, 'INTERVAL', interval), \
                    patch.object(updater.boto3, 'client'), \
                    patch.object(updater, 'run') as run:
                if allowed:
                    updater.main()
                    run.assert_called_once()
                else:
                    with self.assertRaises(ValueError):
                        updater.main()
                    run.assert_not_called()

    def test_default_release_url_uses_public_hostname(self):
        with patch.dict('os.environ', {}, clear=True):
            importlib.reload(updater)
            self.assertEqual(updater.RELEASES,
                             'https://cardinal-carto-public.t3.tigrisfiles.io/releases')
        importlib.reload(updater)

    def test_key_matches_client(self):
        self.assertEqual(updater.object_key('https://example.org/trip.pb'),
                         'gtfs-rt/a5dffcef4b30cc6eb129bdceefea1a4930bfd8371943d4143eb54779f3d9a6ad.pb')

    def test_sources_follow_latest_release_and_deduplicate(self):
        latest = Mock(status=200)
        latest.json.return_value = {'transit': '2026-11-26'}
        manifest = Mock(status=200)
        manifest.json.return_value = {'feeds': [
            {'id': 'one', 'url': 'https://example.org/trip.pb'},
            {'id': 'two', 'url': 'https://example.org/trip.pb'},
            {'id': 'two', 'url': 'https://example.org/vehicle.pb'},
        ]}
        http = Mock()
        http.request.side_effect = [latest, manifest]
        self.assertEqual(updater.sources(http), {
            'https://example.org/trip.pb', 'https://example.org/vehicle.pb',
        })
        self.assertEqual(http.request.call_args_list[1].args,
                         ('GET', f'{updater.RELEASES}/transit/2026-11-26/realtime.json'))
        latest.release_conn.assert_called_once()
        manifest.release_conn.assert_called_once()

    def test_valid_feed_published_unmodified_with_freshness_metadata(self):
        body = feed_message()
        s3 = Mock()
        uploads = []
        def put_object(**kwargs):
            stream = kwargs.pop('Body')
            self.assertTrue(stream.seekable())
            self.assertEqual(stream.tell(), 0)
            uploads.append((kwargs, stream.read()))
        s3.put_object.side_effect = put_object
        http = self.http(body)
        with patch.object(updater.time, 'time', return_value=1000):
            result = refresh_tigris(s3, http, 'https://example.org/trip.pb', BoundedSemaphore(1), 0)
        self.assertTrue(result.succeeded)
        self.assertEqual(uploads, [(dict(
            Bucket=updater.BUCKET, Key=updater.object_key('https://example.org/trip.pb'),
            ContentLength=len(body), ContentType='application/x-protobuf', CacheControl='no-cache',
            Metadata={'fetched-at': '1000'},
        ), body)])
        http.request.return_value.release_conn.assert_called_once()

    def test_invalid_feeds_are_deleted_once_and_retried_as_failures(self):
        key = updater.object_key('https://example.org/trip.pb')
        for body in (b'', b'<html>error</html>', b'\xff'):
            for withdrawn in (False, True):
                s3 = Mock()
                result = refresh_tigris(s3, self.http(body), 'https://example.org/trip.pb',
                                        BoundedSemaphore(1), 0, withdrawn)
                s3.put_object.assert_not_called()
                self.assertEqual(s3.delete_object.call_args_list,
                                 [] if withdrawn else [((), {'Bucket': updater.BUCKET, 'Key': key})])
                self.assertEqual((result.failed_stage, result.withdrawn), ('validation', 'invalid'))

    def test_empty_and_stale_feeds_are_deleted_once(self):
        now = 10_000
        for body, reason in (
                (feed_message(entities=0), 'empty'),
                (feed_message(entities=0, timestamp=now), 'empty'),
                (feed_message(timestamp=now - 601), 'stale'),
                (feed_message(timestamp=now - 1801, alerts=True), 'stale'),
                (feed_message(timestamp=now + 601), 'stale'),
                (feed_message(timestamp=now + 1801, alerts=True), 'stale'),
                (feed_message(timestamp=now + 600), None),
                (feed_message(timestamp=now - 600), None),
                (feed_message(timestamp=now - 1800, alerts=True), None),
                (feed_message(), None)):
            for withdrawn in (False, True):
                s3 = Mock()
                with patch.object(updater.time, 'time', return_value=now):
                    result = refresh_tigris(s3, self.http(body), 'https://example.org/trip.pb',
                                            BoundedSemaphore(1), 0, withdrawn)
                self.assertTrue(result.succeeded)
                self.assertEqual(result.withdrawn, reason)
                self.assertEqual(s3.put_object.called, reason is None)
                self.assertEqual(s3.delete_object.called, reason is not None and not withdrawn)

    def test_local_validation_failure_keeps_the_object(self):
        s3 = Mock()
        with patch.object(updater, 'validate', side_effect=MemoryError):
            result = refresh_tigris(s3, self.http(feed_message()), 'https://example.org/trip.pb',
                                    BoundedSemaphore(1), 0)
        s3.delete_object.assert_not_called()
        s3.put_object.assert_not_called()
        self.assertEqual((result.failed_stage, result.withdrawn), ('validation', None))

    def test_delete_failure_is_retried(self):
        s3 = Mock()
        s3.delete_object.side_effect = TimeoutError
        result = refresh_tigris(s3, self.http(feed_message(entities=0)), 'https://example.org/trip.pb',
                                BoundedSemaphore(1), 0)
        self.assertEqual((result.failed_stage, result.withdrawn), ('delete', None))

    def test_download_failure_leaves_previous_object(self):
        s3 = Mock()
        http = Mock()
        http.request.side_effect = TimeoutError
        result = refresh_tigris(s3, http, 'https://example.org/trip.pb', BoundedSemaphore(1), 0)
        s3.put_object.assert_not_called()
        s3.delete_object.assert_not_called()
        self.assertEqual(result.failed_stage, 'download')

    def test_upload_failure_is_distinguished_from_download_failure(self):
        s3 = Mock()
        s3.put_object.side_effect = TimeoutError
        result = refresh_tigris(s3, self.http(feed_message()),
                                'https://example.org/trip.pb', BoundedSemaphore(1), 0)
        self.assertEqual(result.failed_stage, 'upload')
        self.assertFalse(result.succeeded)

    def test_oversized_feed_is_not_uploaded(self):
        s3 = Mock()
        http = self.http(b'123')
        with patch.object(updater, 'MAX_BYTES', 2):
            result = refresh_tigris(s3, http, 'https://example.org/trip.pb', BoundedSemaphore(1), 0)
        self.assertEqual(result.failed_stage, 'download')
        s3.put_object.assert_not_called()
        http.request.return_value.close.assert_called_once()
        http.request.return_value.release_conn.assert_called_once()

    def test_boto_streams_file_and_can_rewind_on_retry(self):
        message = gtfs_realtime_pb2.FeedMessage()
        message.header.gtfs_realtime_version = '2.0'
        message.entity.add(id='x' * (256 * 1024))
        body = message.SerializeToString()
        http = self.http(body)
        http.request.return_value.stream.return_value = [
            body[i:i + 65536] for i in range(0, len(body), 65536)
        ]
        s3 = updater.boto3.client('s3', endpoint_url='https://example.invalid', region_name='auto',
                                  aws_access_key_id='test', aws_secret_access_key='test',
                                  config=Config(retries={'total_max_attempts': 2}))
        attempts = []

        def send(request):
            self.assertTrue(hasattr(request.body, 'read'))
            digest = hashlib.sha256()
            while chunk := request.body.read(65536):
                digest.update(chunk)
            attempts.append(digest.digest())
            raw = Mock()
            raw.stream.return_value = iter([b''])
            return AWSResponse(request.url, 500 if len(attempts) == 1 else 200, {}, raw)

        with patch.object(s3._endpoint.http_session, 'send', side_effect=send), \
                patch('botocore.endpoint.time.sleep'):
            result = refresh_tigris(s3, http, 'https://example.org/trip.pb', BoundedSemaphore(1), 0)
        self.assertTrue(result.succeeded)
        self.assertEqual(len(attempts), 2)
        self.assertEqual(attempts[0], attempts[1])

    @staticmethod
    def http(body, status=200):
        response = Mock(status=status)
        response.stream.return_value = [body]
        http = Mock()
        http.request.return_value = response
        http.headers = {'Accept-Encoding': 'gzip, deflate'}
        return http

    @staticmethod
    def response(body):
        response = Mock(status_code=200)
        response.iter_content.return_value = [body]
        context = Mock()
        context.__enter__ = Mock(return_value=response)
        context.__exit__ = Mock(return_value=False)
        return context


class DestinationTests(unittest.TestCase):
    url = 'https://example.org/trip.pb'
    config = {'GTFS_RT_UPLOAD_URL': 'https://upload.example.org/', 'GTFS_RT_UPLOAD_TOKEN': 'test-token'}

    def test_configuration(self):
        with patch.object(updater.boto3, 'client') as client:
            with patch.dict('os.environ', {}, clear=True):
                self.assertEqual(set(updater.destinations()), {'tigris'})
            with patch.dict('os.environ', self.config, clear=True):
                self.assertEqual(set(updater.destinations()), {'tigris', 'origin'})
            client.reset_mock()
            with patch.dict('os.environ', dict(self.config, GTFS_RT_UPLOAD_TIGRIS='false'), clear=True):
                self.assertEqual(set(updater.destinations()), {'origin'})
            for env in ({'GTFS_RT_UPLOAD_TIGRIS': 'false'}, {'GTFS_RT_UPLOAD_TIGRIS': 'typo'},
                        {'GTFS_RT_UPLOAD_URL': 'https://upload.example.org'},
                        dict(self.config, GTFS_RT_UPLOAD_URL='http://upload.example.org'),
                        dict(self.config, GTFS_RT_UPLOAD_URL='https://example.org/?foo')):
                with self.subTest(env=env), patch.dict('os.environ', env, clear=True):
                    with self.assertRaises(ValueError):
                        updater.destinations()
            client.assert_not_called()

    def test_dual_upload_streams_identical_bytes_and_time(self):
        body = feed_message()
        copies = {}
        key = updater.object_key(self.url)

        def put_object(**kwargs):
            copies['tigris'] = (kwargs['Body'].read(), kwargs['Metadata']['fetched-at'])

        def send(method, url, **kwargs):
            self.assertEqual((method, url), ('PUT', 'https://upload.example.org/' + key))
            self.assertFalse(kwargs['redirect'])
            headers = kwargs['headers']
            self.assertEqual(headers['Authorization'], 'Bearer test-token')
            self.assertEqual(headers['Content-Length'], str(len(body)))
            copies['origin'] = (kwargs['body'].read(), headers['X-Amz-Meta-Fetched-At'])
            return Mock(status=204)

        with patch.dict('os.environ', self.config, clear=True), patch.object(updater.boto3, 'client') as client:
            stores = updater.destinations()
        client.return_value.put_object.side_effect = put_object
        stores['origin'].http = Mock()
        stores['origin'].http.request.side_effect = send
        http = UpdaterTests.http(body)
        result = updater.refresh(stores, http, self.url, BoundedSemaphore(1), 0)
        self.assertTrue(result.succeeded)
        self.assertFalse(result.partial_upload)
        self.assertEqual(copies, {name: (body, str(result.fetched_at)) for name in stores})
        http.request.assert_called_once()

    def test_origin_only_put_and_withdrawal_reject_redirects(self):
        origin = updater.Origin('https://upload.example.org', 'test-token')
        origin.http = Mock()
        for body, method, stage in ((feed_message(), 'PUT', 'upload'), (b'bad', 'DELETE', 'delete')):
            response = Mock(status=307)
            origin.http.request.return_value = response
            with self.assertLogs(updater.LOG, 'WARNING') as logs:
                result = updater.refresh({'origin': origin}, UpdaterTests.http(body),
                                         self.url, BoundedSemaphore(1), 0)
            self.assertEqual(result.failed_stage, stage)
            args, kwargs = origin.http.request.call_args
            self.assertEqual(args, (method, 'https://upload.example.org/' + updater.object_key(self.url)))
            self.assertFalse(kwargs['redirect'])
            self.assertEqual(kwargs['headers']['Authorization'], 'Bearer test-token')
            response.close.assert_called_once()
            response.release_conn.assert_called_once()
            self.assertNotIn('test-token', str(logs.output))
            self.assertIn('http_status=307', str(logs.output))

    def test_one_failed_destination_keeps_normal_cadence(self):
        for failing in ('origin', 'tigris'):
            stores = {'origin': Mock(), 'tigris': Mock()}
            stores[failing].put.side_effect = TimeoutError
            scheduler = updater.Scheduler()
            scheduler.reconcile({self.url}, 0)
            scheduler.ready(0, 1)
            result = updater.refresh(stores, UpdaterTests.http(feed_message()),
                                     self.url, BoundedSemaphore(1), 0)
            scheduler.complete(self.url, result, 1)
            for store in stores.values():
                store.put.assert_called_once()
            self.assertEqual(scheduler.next_due(), updater.INTERVAL)
            self.assertEqual(scheduler.outcomes, {'partial_upload': 1})

    def test_partial_withdrawal_retries_only_failed_delete_until_next_put(self):
        stores = {'origin': Mock(), 'tigris': Mock()}
        stores['origin'].delete.side_effect = [TimeoutError, None, None]
        scheduler = updater.Scheduler()
        scheduler.reconcile({self.url}, 0)

        def cycle(body):
            now = scheduler.next_due()
            scheduler.ready(now, 1)
            result = updater.refresh(stores, UpdaterTests.http(body), self.url,
                                     BoundedSemaphore(1), now, scheduler.feeds[self.url].deleted)
            scheduler.complete(self.url, result, now)
            return result

        empty = feed_message(entities=0)
        self.assertEqual(cycle(empty).failed_stage, 'delete')
        self.assertEqual(scheduler.next_due(), updater.RETRY_INTERVAL)
        self.assertEqual(cycle(empty).withdrawn, 'empty')
        self.assertEqual(cycle(b'bad').withdrawn, 'invalid')
        self.assertEqual(stores['origin'].delete.call_count, 2)
        self.assertEqual(stores['tigris'].delete.call_count, 1)
        stores['origin'].put.side_effect = TimeoutError
        self.assertTrue(cycle(feed_message()).partial_upload)
        self.assertEqual(cycle(empty).withdrawn, 'empty')
        self.assertEqual(stores['origin'].delete.call_count, 3)
        self.assertEqual(stores['tigris'].delete.call_count, 2)


class SchedulerTests(unittest.TestCase):
    def setUp(self):
        # These timings were written for a 60 s interval; the default is configurable.
        patcher = patch.object(updater, 'INTERVAL', 60)
        patcher.start()
        self.addCleanup(patcher.stop)

    def test_executor_releases_fast_feed_before_slow_feed_finishes(self):
        slow_started = Event()
        release_slow = Event()
        fast_refreshed_while_slow = Event()
        fast_calls = 0

        class Finished(Exception):
            pass

        class StoppingScheduler(updater.Scheduler):
            def complete(self, url, result, now):
                super().complete(url, result, now)
                if url == 'slow':
                    raise Finished

        def refresh(stores, http, url, validators, due_at, deleted):
            nonlocal fast_calls
            if url == 'slow':
                slow_started.set()
                release_slow.wait(2)
            else:
                fast_calls += 1
                if fast_calls == 2:
                    if slow_started.is_set():
                        fast_refreshed_while_slow.set()
                    release_slow.set()
            return updater.RefreshResult(fetched_at=int(time.time()))

        with patch.object(updater, 'INTERVAL', 0.05), \
                patch.object(updater, 'WORKERS', 2), \
                patch.object(updater, 'Scheduler', StoppingScheduler), \
                patch.object(updater, 'sources', return_value={'fast', 'slow'}), \
                patch.object(updater, 'refresh', side_effect=refresh):
            with self.assertRaises(Finished):
                updater.run(Mock())
        self.assertTrue(fast_refreshed_while_slow.is_set())

    def test_fast_feed_refreshes_while_unrelated_feed_is_still_running(self):
        scheduler = updater.Scheduler()
        scheduler.reconcile({'fast', 'slow'}, 0)
        self.assertEqual(scheduler.ready(0, 2), [(0, 'fast'), (0, 'slow')])
        scheduler.complete('fast', updater.RefreshResult(fetched_at=2), 2)
        self.assertEqual(scheduler.ready(59, 1), [])
        self.assertEqual(scheduler.ready(60, 1), [(60, 'fast')])
        self.assertEqual(scheduler.running, {'fast', 'slow'})
        # No overlapping refresh of either URL.
        self.assertEqual(scheduler.ready(120, 2), [])

    def test_withdrawn_state_follows_deletes_and_uploads(self):
        scheduler = updater.Scheduler()
        scheduler.reconcile({'a'}, 0)
        # Unknown after a restart, so the first withdrawal deletes.
        self.assertFalse(scheduler.withdrawn('a'))
        scheduler.ready(0, 1)
        scheduler.complete('a', updater.RefreshResult(fetched_at=0), 0)
        scheduler.ready(60, 1)
        scheduler.complete('a', updater.RefreshResult(fetched_at=60, withdrawn='empty'), 60)
        self.assertTrue(scheduler.withdrawn('a'))
        self.assertIsNone(scheduler.feeds['a'].last_success)
        self.assertEqual(scheduler.next_due(), 120)
        # Download failures keep it; invalid messages keep it and back off.
        scheduler.ready(120, 1)
        scheduler.complete('a', updater.RefreshResult(failed_stage='download'), 120)
        self.assertTrue(scheduler.withdrawn('a'))
        scheduler.ready(135, 1)
        scheduler.complete('a', updater.RefreshResult(fetched_at=135, failed_stage='validation',
                                                      withdrawn='invalid'), 135)
        self.assertTrue(scheduler.withdrawn('a'))
        self.assertEqual(scheduler.next_due(), 165)
        scheduler.ready(165, 1)
        scheduler.complete('a', updater.RefreshResult(fetched_at=165), 165)
        self.assertFalse(scheduler.withdrawn('a'))
        self.assertEqual(scheduler.feeds['a'].failures, 0)
        self.assertEqual(scheduler.outcomes,
                         {'success': 2, 'empty': 1, 'download': 1, 'invalid': 1})

    def test_backoff_is_independent_and_resets_on_success(self):
        scheduler = updater.Scheduler()
        scheduler.reconcile({'fast', 'slow'}, 0)
        scheduler.ready(0, 2)
        scheduler.complete('fast', updater.RefreshResult(fetched_at=1), 1)
        scheduler.complete('slow', updater.RefreshResult(failed_stage='download'), 2)
        self.assertEqual(scheduler.next_due(), 17)
        scheduler.ready(17, 1)
        scheduler.complete('slow', updater.RefreshResult(failed_stage='upload'), 18)
        self.assertEqual(scheduler.next_due(), 48)
        scheduler.ready(48, 1)
        scheduler.complete('slow', updater.RefreshResult(fetched_at=49), 49)
        self.assertEqual(scheduler.feeds['slow'].failures, 0)
        self.assertEqual(scheduler.next_due(), 60)
        self.assertEqual(scheduler.ready(60, 2), [(60, 'fast')])

    def test_removing_and_readding_inflight_source_does_not_duplicate_it(self):
        scheduler = updater.Scheduler()
        scheduler.reconcile({'a', 'b'}, 0)
        scheduler.ready(0, 1)
        scheduler.reconcile({'b'}, 1)
        scheduler.reconcile({'a', 'b'}, 2)
        self.assertEqual(scheduler.ready(2, 2), [(0, 'b')])
        scheduler.reconcile({'a'}, 3)
        scheduler.complete('b', updater.RefreshResult(fetched_at=3), 3)
        self.assertNotIn('b', scheduler.feeds)
        scheduler.complete('a', updater.RefreshResult(fetched_at=4), 4)
        self.assertEqual(scheduler.next_due(), 60)

    def test_overdue_feeds_get_priority_and_do_not_catch_up_in_bursts(self):
        scheduler = updater.Scheduler()
        scheduler.reconcile({'a', 'b'}, 0)
        scheduler.ready(0, 1)
        scheduler.complete('a', updater.RefreshResult(fetched_at=100), 100)
        self.assertEqual(scheduler.ready(100, 1), [(0, 'b')])
        scheduler.complete('b', updater.RefreshResult(fetched_at=101), 101)
        self.assertEqual(scheduler.ready(101, 1), [(100, 'a')])
        scheduler.complete('a', updater.RefreshResult(fetched_at=102), 102)
        self.assertEqual(scheduler.next_due(), 160)

    def test_1051_sources_with_slow_and_failing_feeds(self):
        scheduler = updater.Scheduler()
        urls = {f'{i:04d}' for i in range(1051)}
        scheduler.reconcile(urls, 0)
        events = []
        last = {}
        intervals = []
        now = 0
        while now < 600:
            while events and events[0][0] <= now:
                done, url, successful = heapq.heappop(events)
                result = (updater.RefreshResult(fetched_at=int(done)) if successful else
                          updater.RefreshResult(failed_stage='download'))
                scheduler.complete(url, result, now)
                if successful and int(url) >= 50:
                    if url in last:
                        intervals.append(done - last[url])
                    last[url] = done
            for _, url in scheduler.ready(now, 64 - len(events)):
                slow = int(url) < 50
                heapq.heappush(events, (now + (30 if slow else 0.5), url,
                                        not slow or int(url) % 2 == 0))
            next_done = events[0][0] if events else float('inf')
            next_due = scheduler.next_due() if len(events) < 64 else float('inf')
            now = min(next_done, next_due)
        self.assertEqual(len(last), 1001)
        self.assertGreater(len(intervals), 7000)
        self.assertLessEqual(max(intervals), 90)


if __name__ == '__main__':
    unittest.main()
