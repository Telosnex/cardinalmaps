import 'package:cardinal/sheet/sheet.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

const _screen = Size(400, 800);
const _low = SheetAnchor.fraction(0.25);
const _high = SheetAnchor.fraction(0.75);

/// A page of the harness, named for finding it.
typedef _Page = ({String name, bool collapsible});

/// Pages over one another in a sheet, pushed, popped and replaced by [_HarnessState],
/// each counting the times it's told it was collapsed.
class _Harness extends StatefulWidget {
  const _Harness({super.key, required this.first});

  final _Page first;

  @override
  State<_Harness> createState() => _HarnessState();
}

class _HarnessState extends State<_Harness> {
  late List<_Page> _pages = [widget.first];
  final collapsedTold = <String, int>{};

  void push(_Page page) => setState(() => _pages = [..._pages, page]);

  void replace(_Page page) => setState(() => _pages = [page]);

  void pop() => setState(() => _pages = _pages.sublist(0, _pages.length - 1));

  @override
  Widget build(BuildContext context) => MaterialApp(
    home: Scaffold(
      body: SheetScaffold(
        body: const SizedBox.expand(),
        sheet: Navigator(
          pages: [
            for (final page in _pages)
              SheetPage<void>(
                key: ValueKey(page.name),
                child: SheetContent(
                  anchors: const [_low, _high],
                  collapsible: page.collapsible,
                  onCollapsed: () => collapsedTold.update(
                    page.name,
                    (n) => n + 1,
                    ifAbsent: () => 1,
                  ),
                  slivers: [
                    SliverToBoxAdapter(
                      child: SizedBox(height: 50, child: Text(page.name)),
                    ),
                  ],
                ),
              ),
          ],
          onDidRemovePage: (page) => setState(
            () => _pages = [
              for (final p in _pages)
                if (ValueKey(p.name) != page.key) p,
            ],
          ),
        ),
      ),
    ),
  );
}

final _harness = GlobalKey<_HarnessState>();

Future<SheetController> _pump(WidgetTester tester, _Page first) async {
  tester.view
    ..physicalSize = _screen * 2
    ..devicePixelRatio = 2;
  addTearDown(tester.view.reset);
  await tester.pumpWidget(_Harness(key: _harness, first: first));
  await tester.pumpAndSettle();
  return SheetScaffold.controllerOf(tester.element(find.text(first.name)));
}

Future<void> _settle(
  WidgetTester tester,
  void Function(_HarnessState) change,
) async {
  change(_harness.currentState!);
  await tester.pumpAndSettle();
}

int _told(String page) => _harness.currentState!.collapsedTold[page] ?? 0;

void main() {
  testWidgets('pulled down out of sight, a page is told; at its anchors, not', (
    tester,
  ) async {
    final sheet = await _pump(tester, (name: 'a', collapsible: true));
    sheet.animateTo(_high);
    await tester.pumpAndSettle();
    expect(_told('a'), 0);
    sheet.animateTo(const SheetAnchor.collapsed());
    await tester.pumpAndSettle();
    expect(sheet.isCollapsed, isTrue);
    expect(_told('a'), 1);
  });

  testWidgets('asked to, the page gone back to arrives collapsed, untold', (
    tester,
  ) async {
    final sheet = await _pump(tester, (name: 'a', collapsible: true));
    sheet.animateTo(_high);
    await tester.pumpAndSettle();
    await _settle(tester, (h) => h.push((name: 'b', collapsible: true)));
    sheet.animateTo(const SheetAnchor.collapsed());
    await tester.pumpAndSettle();
    expect(_told('b'), 1);
    sheet.arriveCollapsed();
    expect(sheet.arrivingCollapsed, isTrue);
    await _settle(tester, (h) => h.pop());
    expect(sheet.arrivingCollapsed, isFalse);
    expect(find.text('a'), findsOneWidget);
    // Left at its high anchor, it comes back collapsed: the sheet stays down.
    expect(sheet.isCollapsed, isTrue);
    expect(sheet.extent, 0);
    expect(_told('a'), 0);
    // Brought back, it rises to where it first rests.
    sheet.expand();
    await tester.pumpAndSettle();
    expect(sheet.extent, _screen.height * 0.25);
  });

  testWidgets('asked to, a page put in place of the current one arrives '
      'collapsed, the sheet staying down', (tester) async {
    final sheet = await _pump(tester, (name: 'a', collapsible: true));
    sheet.animateTo(const SheetAnchor.collapsed());
    await tester.pumpAndSettle();
    sheet.arriveCollapsed();
    _harness.currentState!.replace((name: 'home', collapsible: true));
    // Through the transition, the sheet never comes up.
    for (var i = 0; i < 30; i++) {
      await tester.pump(const Duration(milliseconds: 16));
      expect(sheet.extent, 0);
    }
    await tester.pumpAndSettle();
    expect(sheet.isCollapsed, isTrue);
    expect(_told('home'), 0);
  });

  testWidgets('a page that can\'t collapse arrives as ever, and the request is '
      'spent', (tester) async {
    final sheet = await _pump(tester, (name: 'a', collapsible: true));
    sheet.arriveCollapsed();
    await _settle(tester, (h) => h.push((name: 'b', collapsible: false)));
    expect(sheet.extent, _screen.height * 0.25);
    expect(sheet.isCollapsed, isFalse);
    await _settle(tester, (h) => h.push((name: 'c', collapsible: true)));
    expect(sheet.isCollapsed, isFalse);
  });
}
