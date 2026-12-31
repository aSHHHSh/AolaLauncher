// 桌面背包翻页负载样本。编译方式同 DesktopClock.as，改用 -swf BackPackLoad,960,560,50 BackPackLoad.as。
// 约每 750 毫秒更换 72 张独立的不透明位图，18.5 秒后自动退出。仅单独运行。
// BACKPACK_SWAP 依次为页序、逻辑帧号、已运行毫秒、距上次翻页毫秒、脚本耗时毫秒。
// 脚本耗时不含后续 GPU 上传及呈现。搭配 AOLA_BENCH_OUTPUT 和 avm_trace=info 查看。
package {
    import flash.display.Bitmap;
    import flash.display.BitmapData;
    import flash.display.MovieClip;
    import flash.display.Sprite;
    import flash.events.Event;
    import flash.geom.Rectangle;
    import flash.system.fscommand;
    import flash.utils.getTimer;

    public class BackPackLoad extends MovieClip {
        // 0 每次生成新图标，改为 3 可复测来回切换三页时的超分复用。
        // 仍会销毁并重建 BitmapData，不保留上一页的实例。
        private static const REPEAT_PAGES:int = 0;
        private static const COUNT:int = 72;
        private static const PERIOD:int = 750;
        private var grid:Sprite = new Sprite();
        private var marker:Sprite = new Sprite();
        private var progress:Sprite = new Sprite();
        private var models:Array = [];
        private var start:int;
        private var previous:int;
        private var nextPage:int;
        private var pages:int = 0;
        private var frame:int = 0;

        public function BackPackLoad() {
            graphics.beginFill(0x152136);
            graphics.drawRect(0, 0, 960, 560);
            graphics.endFill();
            addChild(grid);
            marker.graphics.lineStyle(3, 0xffcc66);
            marker.graphics.drawRoundRect(-4, -4, 72, 72, 8, 8);
            addChild(marker);
            progress.graphics.beginFill(0x61e5ce);
            progress.graphics.drawRoundRect(0, 0, 60, 7, 6, 6);
            progress.graphics.endFill();
            progress.y = 526;
            addChild(progress);

            start = getTimer();
            previous = start;
            nextPage = start;
            trace("BACKPACK_START " + start);
            switchPage(start);
            addEventListener(Event.ENTER_FRAME, step);
        }

        private function switchPage(now:int):void {
            while (grid.numChildren > 0) {
                var old:Bitmap = grid.removeChildAt(grid.numChildren - 1) as Bitmap;
                old.bitmapData.dispose();
                old.bitmapData = null;
            }
            models = [];
            var pageIndex:int = REPEAT_PAGES > 0 ? pages % REPEAT_PAGES : pages;
            var area:Rectangle;
            for (var i:int = 0; i < COUNT; i++) {
                var id:int = pageIndex * COUNT + i;
                var metadata:Object = { id:id, rank:1 + id % 100, attributes:[] };
                for (var j:int = 0; j < 8; j++) {
                    metadata.attributes.push({ slot:j, stat:(id * 13 + j) % 499, visible:j < 4 });
                }
                models.push(metadata);
                var color:uint = 0x406080 | ((id * 0x451d39) & 0x9f9f7f);
                var pixels:BitmapData = new BitmapData(64, 64, false, color);
                area = new Rectangle(9, 11, 46, 40);
                pixels.fillRect(area, 0x14273d);
                area = new Rectangle(16, 20, 8, 8 + (id % 8));
                pixels.fillRect(area, 0xe0ffff);
                area.x = 40;
                pixels.fillRect(area, 0xe0ffff);
                area = new Rectangle(21, 40, 22, 4);
                pixels.fillRect(area, color);
                area = new Rectangle(5, 56, 4 + int(metadata.rank * 0.5), 4);
                pixels.fillRect(area, 0xfff6bc);
                var icon:Bitmap = new Bitmap(pixels);
                icon.x = 19 + (i % 12) * 78;
                icon.y = 24 + int(i / 12) * 80;
                grid.addChild(icon);
            }
            pages++;
            trace("BACKPACK_SWAP " + pages + " " + frame + " " + (now - start)
                + " " + (now - previous) + " " + (getTimer() - now));
            previous = now;
            nextPage += PERIOD;
            // 避免长停顿后在同一帧或相邻几帧连续翻页。
            if (nextPage < now + 600) nextPage = now + PERIOD;
        }

        private function step(event:Event):void {
            frame++;
            var now:int = getTimer();
            if (now - start >= 18500) {
                removeEventListener(Event.ENTER_FRAME, step);
                trace("BACKPACK_END " + pages + " " + frame + " " + (now - start));
                fscommand("quit");
                return;
            }
            if (now >= nextPage) switchPage(now);
            var slot:int = int(frame / 5) % COUNT;
            marker.x = 19 + (slot % 12) * 78;
            marker.y = 24 + int(slot / 12) * 80;
            progress.x = 20 + Math.abs((frame * 10) % 1720 - 860);
        }
    }
}
